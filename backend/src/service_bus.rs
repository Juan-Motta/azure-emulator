//! Local AMQP queues with SQLite-backed messages.
use fe2o3_amqp_types::{
    definitions::{AmqpError, Error, Handle, ReceiverSettleMode, Role, SenderSettleMode},
    messaging::{
        Accepted, Body, DeliveryState, Message, TargetArchetype,
        annotations::AnnotationKey,
        message::__private::{Deserializable, Serializable},
    },
    performatives::{Performative as P, *},
    primitives::{Timestamp, Value},
};
use futures_util::{StreamExt, stream::FuturesUnordered};
use std::{
    collections::{BTreeMap, BTreeSet},
    io,
    sync::Arc,
    time::Duration,
};
use tokio::{
    net::tcp::WriteHalf,
    net::{TcpListener, TcpStream},
    time::timeout,
};
use uuid::Uuid;
use wire::{frame, handshake, write};
mod admin;
mod cbs;
mod management;
mod portal;
mod store;
mod wire;
pub(crate) use portal::from_portal;
pub(crate) use store::Broker;

type Grants = BTreeMap<String, i64>;

pub(crate) fn valid_name(name: &str) -> bool {
    let bytes = name.as_bytes();
    bytes.len() <= 260
        && bytes.first().is_some_and(u8::is_ascii_alphanumeric)
        && bytes.last().is_some_and(u8::is_ascii_alphanumeric)
        && bytes
            .iter()
            .all(|b| b.is_ascii_alphanumeric() || b"-_.".contains(b))
}

pub(crate) fn subscription(path: &str) -> Option<(&str, &str)> {
    // Keep any trailing slash in the name so valid_name rejects the entire path.
    let mut parts = path.splitn(3, '/');
    let topic = parts.next()?;
    if !parts.next()?.eq_ignore_ascii_case("subscriptions") {
        return None;
    }
    let name = parts.next()?;
    (valid_name(topic) && valid_name(name) && name.len() <= 50).then_some((topic, name))
}

// Only AMQP links may append these protocol suffixes to an entity path.
fn link_target(name: &str) -> Option<(&str, bool, bool)> {
    let entity = name.strip_suffix("/$management").unwrap_or(name);
    let base = entity.strip_suffix("/$deadletterqueue").unwrap_or(entity);
    let dead = base != entity;
    let management = entity != name;
    (valid_name(base) || subscription(base).is_some()).then_some((base, dead, management))
}

type Result<T> = std::result::Result<T, Box<dyn std::error::Error + Send + Sync>>;

const MAX_MESSAGE: usize = 128 * 1024;
const MAX_FRAME: u32 = 256 * 1024;

pub async fn serve(
    listener: Option<TcpListener>,
    admin: Option<TcpListener>,
    broker: Option<Broker>,
) -> io::Result<()> {
    let (Some(listener), Some(broker)) = (listener, broker) else {
        return Ok(());
    };
    let Some(socket) = admin else {
        return listen(listener, broker).await;
    };
    let address = socket.local_addr()?;
    tokio::try_join!(
        crate::serve(Some(socket), admin::router(broker.clone(), address.port())),
        listen(listener, broker)
    )?;
    Ok(())
}

async fn listen(listener: TcpListener, broker: Broker) -> io::Result<()> {
    tokio::select! {
        () = broker.expire_locks() => unreachable!(),
        result = accept_connections(listener, &broker) => result,
    }
}

async fn accept_connections(listener: TcpListener, broker: &Broker) -> io::Result<()> {
    let connections = Arc::new(tokio::sync::Semaphore::new(32));

    loop {
        let (stream, _) = listener.accept().await?;
        let Ok(permit) = connections.clone().try_acquire_owned() else {
            continue;
        };
        let broker = broker.clone();
        tokio::spawn(async move {
            let _permit = permit;
            let _ = connection(stream, broker).await;
        });
    }
}

#[derive(Default)]
struct Session {
    incoming: u32,
    outgoing: u32,
    links: BTreeMap<u32, Link>,
    pending: Option<Delivery>,
    closing: BTreeSet<u32>,
}

// Dropping an AMQP link does not settle the persisted claim.
struct Delivery {
    id: u32,
    handle: u32,
    token: Uuid,
    until: i64,
    queue: i64,
}

struct Link {
    queue: Option<store::Queue>,
    management: bool,
    dead: bool,
    name: String,
    sender: bool,
    settled: bool,
    credit: u32,
    drain: bool,
    count: u32,
}

fn authorized(grants: &Grants, name: &str) -> bool {
    let current = |key: &str| grants.get(key).is_some_and(|t| *t > cbs::now());
    current(name) || name.strip_suffix("/$management").is_some_and(current)
}

fn missing_queue(handle: Handle) -> Detach {
    Detach {
        handle,
        closed: true,
        error: Some(Error::new(
            AmqpError::NotFound,
            "Messaging entity not found".to_string(),
            None,
        )),
    }
}

impl Session {
    fn remove_link(&mut self, handle: u32) -> bool {
        if self.pending.as_ref().is_some_and(|p| p.handle == handle) {
            self.pending = None;
        }
        self.links.remove(&handle).is_some()
    }

    async fn attach(
        &mut self,
        stream: &mut WriteHalf<'_>,
        ch: u16,
        mut a: Attach,
        broker: &Broker,
        grants: &Grants,
    ) -> Result<()> {
        let sender = a.role == Role::Receiver;
        let addr = if sender {
            a.source.as_ref().and_then(|v| v.address.as_ref())
        } else {
            a.target
                .as_deref()
                .and_then(|TargetArchetype::Target(t)| t.address.as_ref())
        }
        .ok_or("missing address")?;
        let port = stream.as_ref().local_addr()?.port();
        let name = if let Some(url) = addr.strip_prefix("amqps://") {
            cbs::local_path(url, port, 5672).ok_or("invalid link address")?
        } else {
            addr.strip_prefix('/').unwrap_or(addr)
        }
        .to_ascii_lowercase();
        let (queue, dead, management) = if name == "$cbs" {
            (None, false, false)
        } else {
            let (base, dead, management) = link_target(&name).ok_or("invalid link address")?;
            if !authorized(grants, &name) || (dead && !sender && !management) {
                return Err("unauthorized link".into());
            }
            let Some(id) = broker.queue(base).await?.filter(|q| {
                if q.topic {
                    !sender && !management && !dead
                } else if q.subscription {
                    sender || management
                } else {
                    true
                }
            }) else {
                // A refused link gets a null terminus and an AMQP error, not a socket reset.
                let handle = a.handle.clone();
                if sender {
                    a.role = Role::Sender;
                    a.initial_delivery_count = Some(0);
                    a.source = None;
                } else {
                    a.role = Role::Receiver;
                    a.initial_delivery_count = None;
                    a.target = None;
                }
                write(stream, 0, ch, a, &[]).await?;
                return write(stream, 0, ch, missing_queue(handle), &[]).await;
            };
            (Some(id), dead, management)
        };
        let h = a.handle.0;
        let count = if sender {
            0
        } else {
            a.initial_delivery_count.unwrap_or(0)
        };
        if self.links.len() + self.closing.len() >= 16
            || self.links.contains_key(&h)
            || self.closing.contains(&h)
        {
            return Err("invalid link".into());
        }
        // Some receivers (including .NET) request Mixed and specify only
        // the receiver mode. First is ReceiveAndDelete, Second is PeekLock.
        let settled = match a.snd_settle_mode {
            SenderSettleMode::Settled => true,
            SenderSettleMode::Unsettled => false,
            SenderSettleMode::Mixed => a.rcv_settle_mode == ReceiverSettleMode::First,
        };
        if sender && queue.is_some() && !management {
            a.snd_settle_mode = if settled {
                SenderSettleMode::Settled
            } else {
                SenderSettleMode::Unsettled
            };
        }
        self.links.insert(
            h,
            Link {
                queue,
                management,
                dead,
                name,
                sender,
                settled,
                credit: 0,
                drain: false,
                count,
            },
        );
        a.role = if sender { Role::Sender } else { Role::Receiver };
        a.max_message_size = Some(MAX_MESSAGE as u64);
        a.initial_delivery_count = sender.then_some(0);
        write(stream, 0, ch, a, &[]).await?;
        if !sender {
            let flow = self.flow(Handle(h), count, 16, false);
            write(stream, 0, ch, flow, &[]).await?;
        }

        Ok(())
    }

    fn flow(&self, handle: Handle, count: u32, credit: u32, drain: bool) -> Flow {
        Flow {
            next_incoming_id: Some(self.incoming),
            incoming_window: 1024,
            next_outgoing_id: self.outgoing,
            outgoing_window: 1024,
            handle: Some(handle),
            delivery_count: Some(count),
            link_credit: Some(credit),
            available: None,
            drain,
            echo: false,
            properties: None,
        }
    }

    async fn transfer(
        &mut self,
        stream: &mut WriteHalf<'_>,
        ch: u16,
        t: Transfer,
        body: &[u8],
        broker: &Broker,
        grants: &mut Grants,
    ) -> Result<()> {
        self.incoming = self.incoming.wrapping_add(1);
        let link = self.links.get_mut(&t.handle.0).ok_or("missing receiver")?;
        if link.sender || t.more || t.aborted || t.resume {
            return Err("unsupported transfer".into());
        }
        let id = t.delivery_id.ok_or("missing delivery")?;
        let response = if let Some(queue) = &link.queue {
            if !authorized(grants, &link.name) {
                return Err("expired".into());
            }
            if body.len() > MAX_MESSAGE || t.message_format.unwrap_or(0) != 0 {
                return Err("expected a small single message".into());
            }
            if link.management {
                Some(management::renew(broker, queue.id, link.dead, body).await?)
            } else {
                let (payload, expires) = enqueue(body)?;
                let sent = if queue.topic {
                    broker.publish(queue.id, payload, expires).await?
                } else {
                    broker.send(queue.id, payload, expires).await?
                };
                if !sent {
                    // Concurrent DELETE: the closed subscription will detach this link.
                    return Ok(());
                }
                None
            }
        } else {
            Some(cbs::authorize(
                body,
                stream.as_ref().local_addr()?.port(),
                grants,
            )?)
        };
        let reply_name = response.as_ref().map(|_| link.name.clone());
        // Replenish producer credit only after the transfer was accepted.
        link.count = link.count.wrapping_add(1);
        if link.count.is_multiple_of(8) {
            let count = link.count;
            write(stream, 0, ch, self.flow(t.handle, count, 16, false), &[]).await?;
        }
        if !t.settled.unwrap_or(false) {
            write(
                stream,
                0,
                ch,
                Disposition {
                    role: Role::Receiver,
                    first: id,
                    last: None,
                    settled: true,
                    state: Some(DeliveryState::Accepted(Accepted {})),
                    batchable: false,
                },
                &[],
            )
            .await?;
        }
        if let Some(reply) = response {
            let (&h, _) = self
                .links
                .iter()
                .find(|(_, l)| {
                    l.sender
                        && (l.queue.is_none() || l.management)
                        && Some(&l.name) == reply_name.as_ref()
                })
                .ok_or("missing reply receiver")?;
            self.send(stream, ch, h, &reply, true).await?;
        }

        Ok(())
    }

    async fn deliver(
        &mut self,
        stream: &mut WriteHalf<'_>,
        ch: u16,
        broker: &Broker,
        grants: &Grants,
    ) -> Result<bool> {
        // Observe before checking SQLite so an expiry notification cannot be lost.
        for queue in self.links.values_mut().filter_map(|l| l.queue.as_mut()) {
            queue.events.mark_unchanged();
        }
        if let Some(p) = &mut self.pending
            && p.until <= store::now_ms()
        {
            if let Some(until) = broker.deadline(p.token).await? {
                p.until = until;
            } else {
                self.pending = None;
            }
        }
        let mut again = false;
        let handles: Vec<_> = self.links.keys().copied().collect();
        for h in handles {
            let link = self.links.get_mut(&h).unwrap();
            let Some(queue) = &mut link.queue else {
                continue;
            };
            if queue.events.has_changed().is_err() {
                self.remove_link(h);
                self.closing.insert(h);
                write(stream, 0, ch, missing_queue(Handle(h)), &[]).await?;
                continue;
            }
            if link.management || !link.sender || link.credit == 0 {
                continue;
            }
            let queue = queue.id;
            let settled = link.settled;
            if self.pending.is_none()
                && authorized(grants, &link.name)
                && let Some(msg) = broker.take(queue, link.dead, settled).await?
            {
                if !settled {
                    self.pending = Some(Delivery {
                        id: self.outgoing,
                        handle: h,
                        token: msg.token,
                        until: msg.until,
                        queue,
                    });
                }
                let bytes = encode_delivery(&msg, settled)?;
                self.send(stream, ch, h, &bytes, settled).await?;
                again |= settled && self.links[&h].credit > 0;
                continue;
            }
            if link.drain {
                link.count = link.count.wrapping_add(link.credit);
                link.credit = 0;
                let count = link.count;
                write(stream, 0, ch, self.flow(Handle(h), count, 0, true), &[]).await?;
            }
        }
        Ok(again)
    }

    async fn send(
        &mut self,
        s: &mut WriteHalf<'_>,
        ch: u16,
        h: u32,
        data: &[u8],
        settled: bool,
    ) -> Result<()> {
        let link = self.links.get_mut(&h).ok_or("missing sender")?;
        link.credit = link.credit.checked_sub(1).ok_or("no credit")?;
        link.count = link.count.wrapping_add(1);
        let id = self.outgoing;
        self.outgoing = self.outgoing.wrapping_add(1);
        let transfer = Transfer {
            handle: Handle(h),
            delivery_id: Some(id),
            delivery_tag: Some(
                self.pending
                    .as_ref()
                    .filter(|p| p.id == id)
                    .map_or_else(Uuid::new_v4, |p| p.token)
                    .to_bytes_le()
                    .to_vec()
                    .into(),
            ),
            message_format: Some(0),
            settled: Some(settled),
            more: false,
            rcv_settle_mode: None,
            state: None,
            resume: false,
            aborted: false,
            batchable: false,
        };
        write(s, 0, ch, transfer, data).await
    }
}

async fn connection(mut stream: TcpStream, broker: Broker) -> Result<()> {
    stream.set_nodelay(true)?;
    timeout(Duration::from_secs(5), handshake(&mut stream)).await??;
    let (mut input, mut stream) = stream.split();
    let mut sessions = BTreeMap::<u16, Session>::new();
    let mut grants = Grants::new();
    let mut opened = false;
    loop {
        // Keep a partially read frame alive when an order arrives first.
        let read = timeout(Duration::from_secs(120), frame(&mut input, 0));
        tokio::pin!(read);
        let (ch, bytes) = loop {
            let mut again = false;
            for (&ch, session) in &mut sessions {
                again |= session.deliver(&mut stream, ch, &broker, &grants).await?;
            }
            let mut changes: FuturesUnordered<_> = sessions
                .values_mut()
                .flat_map(|s| s.links.values_mut())
                .filter_map(|link| Some(link.queue.as_mut()?.events.changed()))
                .collect();
            tokio::select! {
                biased;
                result=&mut read=>break result??,
                _=std::future::ready(()), if again=>{},
                _=changes.next(), if !changes.is_empty()=>{}
            }
        };
        if bytes.is_empty() {
            continue;
        }
        let mut body = bytes.as_slice();
        let p: P = match serde_amqp::from_reader(&mut body) {
            Ok(frame) => frame,
            Err(_) if bytes.starts_with(&[0, 0x53, 0x15]) => management::node_disposition(&bytes)?,
            Err(e) => return Err(e.into()),
        };
        if !opened && !matches!(p, P::Open(_)) {
            return Err("expected Open".into());
        }
        match p {
            P::Open(mut open) => {
                if opened || ch != 0 {
                    return Err("invalid Open".into());
                }
                opened = true;
                open.container_id = "azemu".into();
                open.hostname = None;
                open.properties = None;
                open.max_frame_size = MaxFrameSize(MAX_FRAME);
                open.idle_time_out = Some(60000);
                write(&mut stream, 0, ch, open, &[]).await?;
            }
            P::Begin(mut begin) => {
                if sessions.len() >= 8 || sessions.contains_key(&ch) {
                    return Err("invalid session".into());
                }
                sessions.insert(
                    ch,
                    Session {
                        incoming: begin.next_outgoing_id,
                        ..Default::default()
                    },
                );
                begin.remote_channel = Some(ch);
                begin.next_outgoing_id = 0;
                write(&mut stream, 0, ch, begin, &[]).await?;
            }
            P::End(_) => {
                sessions.remove(&ch);
                write(&mut stream, 0, ch, End { error: None }, &[]).await?;
            }
            P::Close(_) => {
                write(&mut stream, 0, ch, Close { error: None }, &[]).await?;
                return Ok(());
            }
            other => {
                let session = sessions.get_mut(&ch).ok_or("missing session")?;
                match other {
                    P::Attach(a) => session.attach(&mut stream, ch, a, &broker, &grants).await?,
                    P::Flow(f) => {
                        if let Some(h) = f.handle {
                            if session.closing.contains(&h.0) {
                                continue;
                            }
                            let l = session.links.get_mut(&h.0).ok_or("missing link")?;
                            l.drain = f.drain;
                            l.credit = f
                                .delivery_count
                                .unwrap_or(0)
                                .wrapping_add(f.link_credit.unwrap_or(0))
                                .saturating_sub(l.count);
                        }
                    }
                    // Frames may already be in flight when we initiate a detach.
                    P::Transfer(t) if session.closing.contains(&t.handle.0) => {
                        session.incoming = session.incoming.wrapping_add(1);
                    }
                    P::Transfer(t) => {
                        session
                            .transfer(&mut stream, ch, t, body, &broker, &mut grants)
                            .await?
                    }
                    P::Disposition(mut d) => {
                        if d.role == Role::Receiver {
                            let mut accepted = false;
                            if session.pending.as_ref().is_some_and(|p| p.id == d.first) {
                                let delivery = session.pending.take().unwrap();
                                let link = &session.links[&delivery.handle];
                                if !authorized(&grants, &link.name) {
                                    return Err("expired".into());
                                }
                                let outcome = management::outcome(d.state.as_ref())?;
                                accepted = broker
                                    .settle(delivery.queue, delivery.token, outcome)
                                    .await?;
                            }
                            if accepted && let Some(DeliveryState::Rejected(r)) = &mut d.state {
                                r.error = None;
                            }
                            if !accepted {
                                d.state = Some(management::lost());
                            }
                            if !d.settled {
                                write(
                                    &mut stream,
                                    0,
                                    ch,
                                    Disposition {
                                        role: Role::Sender,
                                        settled: true,
                                        ..d
                                    },
                                    &[],
                                )
                                .await?;
                            }
                        }
                    }
                    P::Detach(d) => {
                        session.closing.remove(&d.handle.0);
                        if session.remove_link(d.handle.0) {
                            write(&mut stream, 0, ch, d, &[]).await?;
                        }
                    }
                    _ => unreachable!(),
                }
            }
        }
    }
}

pub(crate) const MAX_TEXT: usize = 64 * 1024;

fn text_message(bytes: Vec<u8>) -> Result<(Vec<u8>, Option<i64>)> {
    let msg = Message::builder().data(bytes).build();
    enqueue(&serde_amqp::to_vec(&Serializable(msg))?)
}

fn enqueue(bytes: &[u8]) -> Result<(Vec<u8>, Option<i64>)> {
    let Deserializable(mut msg): Deserializable<Message<Body<Value>>> =
        serde_amqp::from_slice(bytes)?;
    msg.properties
        .get_or_insert_default()
        .message_id
        .get_or_insert_with(|| Uuid::new_v4().to_string().into());
    let annotations = msg.message_annotations.get_or_insert_default();
    let now = store::now_ms();
    let expires = msg
        .header
        .as_ref()
        .and_then(|h| h.ttl)
        .map(|ttl| now + i64::from(ttl))
        .or_else(|| {
            msg.properties
                .as_ref()?
                .absolute_expiry_time
                .as_ref()
                .map(Timestamp::milliseconds)
        });
    msg.properties.get_or_insert_default().absolute_expiry_time =
        expires.map(Timestamp::from_milliseconds);
    annotations.insert(
        "x-opt-enqueued-time".into(),
        Value::Timestamp(Timestamp::from_milliseconds(now)),
    );
    Ok((serde_amqp::to_vec(&Serializable(msg))?, expires))
}

fn encode_delivery(msg: &store::Message, settled: bool) -> Result<Vec<u8>> {
    let Deserializable(mut order): Deserializable<Message<Body<Value>>> =
        serde_amqp::from_slice(&msg.payload)?;
    let header = order.header.take().unwrap_or_default();
    for (key, val) in [
        ("DeadLetterReason", &msg.reason),
        ("DeadLetterErrorDescription", &msg.description),
    ] {
        if let Some(value) = val {
            order
                .application_properties
                .get_or_insert_default()
                .insert(key.to_owned(), value.clone().into());
        }
    }
    let annotations = order.message_annotations.get_or_insert_default();
    annotations.insert("x-opt-sequence-number".into(), Value::Long(msg.id));
    if settled {
        annotations.shift_remove(&"x-opt-locked-until" as &dyn AnnotationKey);
    } else {
        annotations.insert(
            "x-opt-locked-until".into(),
            Value::Timestamp(Timestamp::from_milliseconds(msg.until)),
        );
    }
    // The default Header serializer omits zero, but SDKs read a missing count as null.
    use std::result::Result;
    #[derive(serde_amqp::SerializeComposite)]
    #[amqp_contract(
        name = "amqp:header:list",
        code = "0x0000_0000:0x0000_0070",
        encoding = "list"
    )]
    struct DeliveryHeader {
        durable: bool,
        priority: u8,
        ttl: Option<u32>,
        first_acquirer: bool,
        delivery_count: u32,
    }

    let mut bytes = serde_amqp::to_vec(&DeliveryHeader {
        durable: header.durable,
        priority: header.priority.0,
        ttl: header.ttl,
        first_acquirer: header.first_acquirer,
        delivery_count: msg.count,
    })?;
    bytes.extend(serde_amqp::to_vec(&Serializable(order))?);
    Ok(bytes)
}
