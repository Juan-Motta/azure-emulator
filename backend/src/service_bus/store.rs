//! SQLite owns messages and lock tokens. AMQP session handles stay in memory.
use super::Result;
use sqlx::{
    SqlitePool,
    sqlite::{SqliteLockingMode, SqlitePoolOptions},
};
use std::{
    collections::HashMap,
    path::Path,
    sync::{Arc, Mutex},
};
use tokio::{
    sync::{Notify, watch},
    time::{Duration, sleep},
};
use uuid::Uuid;

pub(super) fn now_ms() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap_or_default()
        .as_millis() as i64
}

const LOCK_MS: i64 = 60_000;

pub(super) struct Message {
    pub id: i64,
    pub payload: Vec<u8>,
    pub count: u32,
    pub reason: Option<String>,
    pub description: Option<String>,
    pub token: Uuid,
    pub until: i64,
}

pub(super) enum Outcome {
    Complete,
    Abandon,
    Expire,
    DeadLetter(Option<String>, Option<String>),
}

pub(super) struct Queue {
    pub topic: bool,
    pub subscription: bool,
    pub id: i64,
    pub events: watch::Receiver<()>,
}

#[derive(Clone)]
pub(crate) struct Broker {
    pub(super) db: SqlitePool,
    claimed: Arc<Notify>,
    signals: Arc<Mutex<HashMap<i64, watch::Sender<()>>>>,
}

async fn insert_queue(
    conn: &mut sqlx::SqliteConnection,
    queue: i64,
    payload: Vec<u8>,
    expires: Option<i64>,
) -> sqlx::Result<bool> {
    let inserted = sqlx::query(
        "INSERT INTO messages(queue,payload,expires) SELECT id,?,? FROM queues WHERE id=?",
    )
    .bind(payload)
    .bind(expires)
    .bind(queue)
    .execute(conn)
    .await?;
    Ok(inserted.rows_affected() != 0)
}

async fn insert_topic(
    conn: &mut sqlx::SqliteConnection,
    topic: i64,
    payload: Vec<u8>,
    expires: Option<i64>,
) -> sqlx::Result<Vec<i64>> {
    sqlx::query_scalar(
        "INSERT INTO messages(queue,payload,expires)
             SELECT id,?,? FROM queues WHERE parent=? RETURNING queue",
    )
    .bind(payload)
    .bind(expires)
    .bind(topic)
    .fetch_all(conn)
    .await
}

impl Broker {
    pub(crate) async fn close(&self) {
        self.db.close().await;
    }

    pub async fn open(dir: &Path) -> Result<Self> {
        // One broker owns recovery. Never reset locks under another running process.
        let options = crate::store::options(&dir.join("servicebus.sqlite"))
            .locking_mode(SqliteLockingMode::Exclusive);
        let db = SqlitePoolOptions::new()
            .max_connections(1)
            .idle_timeout(None)
            .max_lifetime(None)
            .connect_with(options)
            .await?;
        Self::init(db).await
    }

    pub(super) async fn init(db: SqlitePool) -> Result<Self> {
        let mut tx = db.begin_with("BEGIN EXCLUSIVE").await?;
        sqlx::raw_sql(
            "
            CREATE TABLE IF NOT EXISTS queues(
                id INTEGER PRIMARY KEY AUTOINCREMENT, name TEXT NOT NULL UNIQUE COLLATE NOCASE
            );
            CREATE TABLE IF NOT EXISTS messages(
                id INTEGER PRIMARY KEY AUTOINCREMENT,
                queue INTEGER NOT NULL REFERENCES queues(id) ON DELETE CASCADE,
                payload BLOB NOT NULL, locked INTEGER NOT NULL DEFAULT 0
            );
            CREATE INDEX IF NOT EXISTS ready ON messages(queue,locked,id);
        ",
        )
        .execute(&mut *tx)
        .await?;
        let version: i64 = sqlx::query_scalar("PRAGMA user_version")
            .fetch_one(&mut *tx)
            .await?;
        if version == 0 {
            sqlx::raw_sql("INSERT INTO queues(name) VALUES('orders'); PRAGMA user_version=1;")
                .execute(&mut *tx)
                .await?;
        }
        if version < 2 {
            sqlx::raw_sql(
                "
                ALTER TABLE messages ADD COLUMN token BLOB;
                ALTER TABLE messages ADD COLUMN until_ms INTEGER;
                ALTER TABLE messages ADD COLUMN expires INTEGER;
                ALTER TABLE messages ADD COLUMN attempts INTEGER NOT NULL DEFAULT 0;
                ALTER TABLE messages ADD COLUMN dead INTEGER NOT NULL DEFAULT 0;
                ALTER TABLE messages ADD COLUMN reason TEXT;
                ALTER TABLE messages ADD COLUMN description TEXT;
                DROP INDEX ready;
                CREATE INDEX ready ON messages(queue,dead,locked,id);
                CREATE INDEX expired ON messages(queue,expires) WHERE expires IS NOT NULL AND locked=0;
                CREATE UNIQUE INDEX claims ON messages(token) WHERE token IS NOT NULL;
                PRAGMA user_version=2;
            ",
            )
            .execute(&mut *tx)
            .await?;
        }
        if version < 3 {
            sqlx::raw_sql("
                ALTER TABLE queues ADD COLUMN topic INTEGER NOT NULL DEFAULT 0;
                ALTER TABLE queues ADD COLUMN parent INTEGER REFERENCES queues(id) ON DELETE CASCADE;
                CREATE INDEX subscriptions ON queues(parent,name);
                PRAGMA user_version=3;
            ").execute(&mut *tx).await?;
        }
        if version < 4 {
            sqlx::query("ALTER TABLE queues ADD COLUMN quarantined INTEGER NOT NULL DEFAULT 0")
                .execute(&mut *tx)
                .await?;
            // v3 accepted trailing path segments. Detach invalid subscriptions so
            // publishing and cascading topic deletion cannot touch their copies.
            let subscriptions: Vec<(i64, String)> =
                sqlx::query_as("SELECT id,name FROM queues WHERE parent IS NOT NULL")
                    .fetch_all(&mut *tx)
                    .await?;
            for (id, path) in subscriptions {
                if super::subscription(&path).is_none() {
                    sqlx::query("UPDATE queues SET parent=NULL,quarantined=1 WHERE id=?")
                        .bind(id)
                        .execute(&mut *tx)
                        .await?;
                }
            }
            sqlx::query("PRAGMA user_version=4")
                .execute(&mut *tx)
                .await?;
        }
        // Only legacy claims have no usable deadline. Preserve live locks across restarts.
        sqlx::query(
            "UPDATE messages SET locked=0,token=NULL,until_ms=NULL
                     WHERE locked=1 AND (token IS NULL OR until_ms IS NULL)",
        )
        .execute(&mut *tx)
        .await?;
        sqlx::query("CREATE INDEX IF NOT EXISTS deadlines ON messages(until_ms) WHERE locked=1")
            .execute(&mut *tx)
            .await?;
        // Peek merges locked and unlocked messages in sequence order.
        sqlx::query("CREATE INDEX IF NOT EXISTS message_peek ON messages(queue,dead,id)")
            .execute(&mut *tx)
            .await?;
        tx.commit().await?;
        Ok(Self {
            db,
            claimed: Default::default(),
            signals: Default::default(),
        })
    }

    pub(super) async fn queue(&self, name: &str) -> Result<Option<Queue>> {
        // Keep the sole connection until subscribed: DELETE cannot slip between the two.
        let mut conn = self.db.acquire().await?;
        let row: Option<(i64, bool, bool)> = sqlx::query_as(
            "SELECT id,topic,parent IS NOT NULL FROM queues WHERE name=? AND quarantined=0",
        )
        .bind(name)
        .fetch_optional(&mut *conn)
        .await?;
        Ok(row.map(|(id, topic, subscription)| {
            let mut signals = self.signals.lock().unwrap();
            signals.retain(|_, sender| sender.receiver_count() > 0);
            let events = signals
                .entry(id)
                .or_insert_with(|| watch::channel(()).0)
                .subscribe();
            Queue {
                id,
                events,
                topic,
                subscription,
            }
        }))
    }

    pub(super) async fn delete(&self, name: &str, generation: Option<i64>) -> sqlx::Result<bool> {
        let mut tx = self.db.begin().await?;
        // Cascaded subscriptions also own AMQP links. Capture their IDs before DELETE.
        let ids: Vec<i64> = sqlx::query_scalar(
            "SELECT id FROM queues WHERE name=?1 OR parent=(SELECT id FROM queues WHERE name=?1)",
        )
        .bind(name)
        .fetch_all(&mut *tx)
        .await?;
        let result = sqlx::query("DELETE FROM queues WHERE name=?1 AND (?2 IS NULL OR id=?2)")
            .bind(name)
            .bind(generation)
            .execute(&mut *tx)
            .await?;
        if result.rows_affected() == 0 {
            return Ok(false);
        }
        tx.commit().await?;
        let mut signals = self.signals.lock().unwrap();
        for id in &ids {
            signals.remove(id);
        }
        Ok(true)
    }

    fn notify(&self, queue: i64) {
        if let Some(sender) = self.signals.lock().unwrap().get(&queue) {
            sender.send_replace(());
        }
    }

    pub(crate) async fn begin_seed(&self) -> sqlx::Result<sqlx::Transaction<'_, sqlx::Sqlite>> {
        self.db.begin().await
    }

    // Ephemeral startup only: there are no receivers to notify yet.
    pub(crate) async fn seed_entity(
        tx: &mut sqlx::SqliteConnection,
        name: &str,
        subscriptions: Option<Vec<String>>,
        messages: Vec<String>,
    ) -> Result<()> {
        let topic = subscriptions.is_some();
        let id = if !topic && name.eq_ignore_ascii_case("orders") {
            sqlx::query_scalar("SELECT id FROM queues WHERE name='orders' AND topic=0")
                .fetch_one(&mut *tx)
                .await?
        } else {
            super::admin::insert(tx, name, topic, None)
                .await
                .map_err(|s| s.to_string())?
        };
        if let Some(subscriptions) = subscriptions {
            for sub in subscriptions {
                let path = format!("{name}/Subscriptions/{sub}");
                super::admin::insert(tx, &path, true, Some(id))
                    .await
                    .map_err(|s| s.to_string())?;
            }
        }
        for text in messages {
            let (payload, expires) = super::text_message(text.into_bytes())?;
            if topic {
                insert_topic(tx, id, payload, expires).await?;
            } else if !insert_queue(tx, id, payload, expires).await? {
                return Err("missing queue".into());
            }
        }
        Ok(())
    }

    pub(super) async fn send(
        &self,
        queue: i64,
        payload: Vec<u8>,
        expires: Option<i64>,
    ) -> Result<bool> {
        let mut conn = self.db.acquire().await?;
        if !insert_queue(&mut conn, queue, payload, expires).await? {
            return Ok(false);
        }
        drop(conn);
        self.notify(queue);
        Ok(true)
    }

    pub(super) async fn publish(
        &self,
        topic: i64,
        payload: Vec<u8>,
        expires: Option<i64>,
    ) -> Result<bool> {
        // A single statement snapshots all current subscriptions. Zero copies is valid.
        let mut tx = self.db.begin().await?;
        let recipients = insert_topic(&mut tx, topic, payload, expires).await?;
        let exists = !recipients.is_empty()
            || sqlx::query_scalar::<_, bool>(
                "SELECT EXISTS(SELECT 1 FROM queues WHERE id=? AND topic=1)",
            )
            .bind(topic)
            .fetch_one(&mut *tx)
            .await?;
        tx.commit().await?;
        for queue in recipients {
            self.notify(queue);
        }
        Ok(exists)
    }

    pub(super) async fn take(
        &self,
        queue: i64,
        dead: bool,
        settled: bool,
    ) -> Result<Option<Message>> {
        let mut tx = self.db.begin().await?;
        let now = now_ms();
        if !dead {
            sqlx::query("DELETE FROM messages WHERE queue=? AND locked=0 AND expires<=?")
                .bind(queue)
                .bind(now)
                .execute(&mut *tx)
                .await?;
        }
        let token = Uuid::new_v4();
        let until = now + LOCK_MS;
        let sql = if settled {
            "DELETE FROM messages WHERE id=(SELECT id FROM messages WHERE queue=? AND dead=? AND locked=0 ORDER BY id LIMIT 1)
             RETURNING id,payload,attempts,reason,description"
        } else {
            "UPDATE messages SET locked=1,token=?3,until_ms=?4 WHERE id=(SELECT id FROM messages WHERE queue=?1 AND dead=?2 AND locked=0 ORDER BY id LIMIT 1)
             RETURNING id,payload,attempts,reason,description"
        };
        let mut query =
            sqlx::query_as::<_, (i64, Vec<u8>, u32, Option<String>, Option<String>)>(sql)
                .bind(queue)
                .bind(dead);
        if !settled {
            query = query.bind(token.as_bytes().as_slice()).bind(until);
        }
        let row = query.fetch_optional(&mut *tx).await?;
        // RETURNING can yield a row before SQLite detects a deferred failure.
        tx.commit().await?;
        if !settled && row.is_some() {
            self.claimed.notify_one();
        }
        Ok(
            row.map(|(id, payload, count, reason, description)| Message {
                id,
                payload,
                count,
                reason,
                description,
                token,
                until,
            }),
        )
    }

    pub(super) async fn renew(&self, queue: i64, dead: bool, token: Uuid) -> Result<Option<i64>> {
        let mut conn = self.db.acquire().await?;
        let now = now_ms();
        let until = now + LOCK_MS;
        let result = sqlx::query(
            "UPDATE messages SET until_ms=? WHERE queue=? AND dead=? AND token=? AND until_ms>?",
        )
        .bind(until)
        .bind(queue)
        .bind(dead)
        .bind(token.as_bytes().as_slice())
        .bind(now)
        .execute(&mut *conn)
        .await?;
        Ok((result.rows_affected() == 1).then_some(until))
    }

    pub(super) async fn deadline(&self, token: Uuid) -> Result<Option<i64>> {
        Ok(
            sqlx::query_scalar("SELECT until_ms FROM messages WHERE token=?")
                .bind(token.as_bytes().as_slice())
                .fetch_optional(&self.db)
                .await?,
        )
    }

    pub(super) async fn settle(&self, queue: i64, token: Uuid, outcome: Outcome) -> Result<bool> {
        let mut conn = self.db.acquire().await?;
        let now = now_ms();
        let complete = matches!(outcome, Outcome::Complete);
        let expire = matches!(outcome, Outcome::Expire);
        let query = match outcome {
            Outcome::Complete => sqlx::query("DELETE FROM messages WHERE token=? AND until_ms>?"),
            Outcome::DeadLetter(reason, description) => sqlx::query(
                "UPDATE messages SET locked=0,token=NULL,until_ms=NULL,dead=1,expires=NULL,reason=?,description=?
                 WHERE dead=0 AND token=? AND until_ms>?",
            )
            .bind(reason)
            .bind(description),
            // An expired row stays ineligible until normal lazy TTL cleanup.
            Outcome::Abandon | Outcome::Expire => sqlx::query(
                "UPDATE messages SET locked=0,token=NULL,until_ms=NULL,attempts=attempts+1,
                 dead=CASE WHEN expires<=?3 THEN 0 WHEN attempts>=9 THEN 1 ELSE dead END,
                 reason=CASE WHEN dead=0 AND attempts>=9 AND (expires IS NULL OR expires>?3)
                             THEN 'MaxDeliveryCountExceeded' ELSE reason END,
                 expires=CASE WHEN attempts>=9 AND expires>?3 THEN NULL ELSE expires END
                 WHERE token=?2 AND (until_ms<=?3)=?1",
            ).bind(expire),
        };
        let changed = query
            .bind(token.as_bytes().as_slice())
            .bind(now)
            .execute(&mut *conn)
            .await?
            .rows_affected()
            == 1;
        if changed && !complete {
            self.notify(queue);
        }
        Ok(changed)
    }

    // The broker, not the receiver, owns expiry. Recheck the token and deadline
    // in settle: another connection can renew or settle while we sleep.
    pub(super) async fn expire_locks(&self) {
        loop {
            if let Err(error) = self.expire_next().await {
                eprintln!("Service Bus lock expiry: {error}");
                sleep(Duration::from_secs(1)).await;
            }
        }
    }

    async fn expire_next(&self) -> Result<()> {
        let next: Option<(i64, Vec<u8>, i64)> = sqlx::query_as(
            "SELECT queue,token,until_ms FROM messages WHERE locked=1 ORDER BY until_ms LIMIT 1",
        )
        .fetch_optional(&self.db)
        .await?;
        let Some((queue, bytes, until)) = next else {
            self.claimed.notified().await;
            return Ok(());
        };
        // New claims have the same duration and cannot precede this deadline.
        let delay = until.saturating_sub(now_ms()).max(0) as u64;
        sleep(Duration::from_millis(delay)).await;
        self.settle(queue, Uuid::from_slice(&bytes)?, Outcome::Expire)
            .await?;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    async fn broker() -> Result<Broker> {
        let db = SqlitePoolOptions::new()
            .max_connections(1)
            .connect("sqlite::memory:")
            .await?;
        Broker::init(db).await
    }

    #[tokio::test]
    async fn failed_commit_never_returns_a_delivery() -> Result<()> {
        let broker = broker().await?;
        let queue = broker.queue("orders").await?.unwrap();
        broker.send(queue.id, vec![1], None).await?;
        sqlx::raw_sql(
            "
            CREATE TABLE fault(id INTEGER REFERENCES queues(id) DEFERRABLE INITIALLY DEFERRED);
            CREATE TRIGGER fail_lock AFTER UPDATE OF locked ON messages WHEN new.locked=1
                BEGIN INSERT INTO fault VALUES(-1); END;
            CREATE TRIGGER fail_delete AFTER DELETE ON messages
                BEGIN INSERT INTO fault VALUES(-1); END;
        ",
        )
        .execute(&broker.db)
        .await?;
        for settled in [true, false] {
            assert!(broker.take(queue.id, false, settled).await.is_err());
            let rows: Vec<(i64, i64)> = sqlx::query_as("SELECT id,locked FROM messages")
                .fetch_all(&broker.db)
                .await?;
            assert_eq!(rows, [(1, 0)]);
        }
        Ok(())
    }

    #[tokio::test]
    async fn notifications_follow_queue_identity() -> Result<()> {
        let broker = broker().await?;
        sqlx::query("INSERT INTO queues(name) VALUES('idle')")
            .execute(&broker.db)
            .await?;
        let orders = broker.queue("orders").await?.unwrap();
        let idle = broker.queue("idle").await?.unwrap();
        broker.send(orders.id, vec![1], None).await?;
        assert!(orders.events.has_changed()?);
        assert!(!idle.events.has_changed()?);
        assert!(broker.delete("ORDERS", None).await?);
        assert!(orders.events.has_changed().is_err());
        assert!(!idle.events.has_changed()?);
        Ok(())
    }

    #[tokio::test]
    async fn expired_tokens_cannot_settle_redelivery_and_ten_failures_move_to_dlq() -> Result<()> {
        let b = broker().await?;
        let q = b.queue("orders").await?.unwrap().id;
        b.send(q, vec![1], Some(1)).await?;
        assert!(b.take(q, false, false).await?.is_none());
        b.send(q, vec![2], None).await?;
        let first = b.take(q, false, false).await?.unwrap();
        assert!(b.renew(q, true, first.token).await?.is_none());
        assert!(b.renew(q + 1, false, first.token).await?.is_none());
        let renewed = b.renew(q, false, first.token).await?.unwrap();
        assert!(renewed >= first.until);
        sqlx::query("UPDATE messages SET until_ms=1")
            .execute(&b.db)
            .await?;
        assert!(b.renew(q, false, first.token).await?.is_none());
        assert!(!b.settle(q, first.token, Outcome::Complete).await?);
        assert!(b.settle(q, first.token, Outcome::Expire).await?);
        for n in 1..10 {
            let retry = b.take(q, false, false).await?.unwrap();
            assert_eq!(retry.count, n);
            assert!(!b.settle(q, first.token, Outcome::Abandon).await?);
            assert!(b.settle(q, retry.token, Outcome::Abandon).await?);
        }
        assert!(b.take(q, false, false).await?.is_none());
        let dead = b.take(q, true, false).await?.unwrap();
        assert_eq!(dead.reason.as_deref(), Some("MaxDeliveryCountExceeded"));
        assert_eq!(dead.payload, [2]);
        assert!(b.settle(q, dead.token, Outcome::Complete).await?);
        assert!(b.take(q, true, true).await?.is_none());
        Ok(())
    }

    #[tokio::test]
    async fn ttl_wins_over_tenth_failure_but_not_completion() -> Result<()> {
        let b = broker().await?;
        let q = b.queue("orders").await?.unwrap().id;
        for outcome in [Outcome::Abandon, Outcome::Expire, Outcome::Complete] {
            b.send(q, vec![1], None).await?;
            let m = b.take(q, false, false).await?.unwrap();
            sqlx::query("UPDATE messages SET expires=1,attempts=9,until_ms=?")
                .bind(if matches!(outcome, Outcome::Expire) {
                    1
                } else {
                    m.until
                })
                .execute(&b.db)
                .await?;
            assert!(b.settle(q, m.token, outcome).await?);
            assert!(b.take(q, true, true).await?.is_none());
            assert!(b.take(q, false, true).await?.is_none());
        }
        Ok(())
    }

    #[tokio::test]
    async fn expiry_retries_after_sqlite_failure_without_a_receiver() -> Result<()> {
        let b = broker().await?;
        let mut q = b.queue("orders").await?.unwrap();
        b.send(q.id, vec![7], None).await?;
        let original = b.take(q.id, false, false).await?.unwrap();
        q.events.mark_unchanged();
        sqlx::raw_sql(
            "UPDATE messages SET until_ms=1;
            CREATE TRIGGER fail_once BEFORE UPDATE OF locked ON messages
            WHEN new.locked=0 BEGIN SELECT RAISE(ABORT,'temporary failure'); END;",
        )
        .execute(&b.db)
        .await?;
        assert!(b.expire_next().await.is_err());
        assert_eq!(b.deadline(original.token).await?, Some(1));
        sqlx::query("DROP TRIGGER fail_once").execute(&b.db).await?;
        b.expire_next().await?;
        assert!(q.events.has_changed()?);
        let retry = b.take(q.id, false, false).await?.unwrap();
        assert_eq!(retry.id, original.id);
        assert_eq!(retry.count, 1);
        assert_ne!(retry.token, original.token);
        assert!(!b.settle(q.id, original.token, Outcome::Complete).await?);
        assert!(b.settle(q.id, retry.token, Outcome::Complete).await?);
        Ok(())
    }

    #[tokio::test]
    async fn publication_is_atomic_and_bound_to_the_topic_generation() -> Result<()> {
        let b = broker().await?;
        sqlx::raw_sql("
            INSERT INTO queues(name,topic) VALUES('events',1);
            INSERT INTO queues(name,parent) SELECT 'events/subscriptions/a',id FROM queues WHERE name='events';
            INSERT INTO queues(name,parent) SELECT 'events/subscriptions/b',id FROM queues WHERE name='events';
            CREATE TABLE fault(id INTEGER REFERENCES queues(id) DEFERRABLE INITIALLY DEFERRED);
            CREATE TRIGGER fail_copy AFTER INSERT ON messages
                WHEN new.queue=(SELECT id FROM queues WHERE name='events/subscriptions/b')
                BEGIN INSERT INTO fault VALUES(-1); END;
        ").execute(&b.db).await?;
        let topic = b.queue("EVENTS").await?.unwrap();
        let a = b.queue("events/Subscriptions/a").await?.unwrap();
        let b_link = b.queue("events/subscriptions/b").await?.unwrap();
        assert!(b.publish(topic.id, vec![1], None).await.is_err());
        for sub in [&a, &b_link] {
            assert!(!sub.events.has_changed()?);
            assert!(b.take(sub.id, false, true).await?.is_none());
        }
        sqlx::query("DROP TRIGGER fail_copy").execute(&b.db).await?;
        assert!(b.publish(topic.id, vec![2], None).await?);
        assert!(a.events.has_changed()? && b_link.events.has_changed()?);
        assert!(b.delete("events", None).await?);
        for link in [&topic, &a, &b_link] {
            assert!(link.events.has_changed().is_err());
        }
        sqlx::query("INSERT INTO queues(name,topic) VALUES('events',1)")
            .execute(&b.db)
            .await?;
        assert!(!b.publish(topic.id, vec![3], None).await?);
        assert!(b.queue("events/subscriptions/a").await?.is_none());
        assert_eq!(
            sqlx::query_scalar::<_, i64>("SELECT COUNT(*) FROM messages")
                .fetch_one(&b.db)
                .await?,
            0
        );
        Ok(())
    }

    #[tokio::test]
    async fn subscription_migration_quarantines_invalid_recipients() -> Result<()> {
        let db = SqlitePoolOptions::new()
            .max_connections(1)
            .connect("sqlite::memory:")
            .await?;
        sqlx::raw_sql("
            CREATE TABLE queues(id INTEGER PRIMARY KEY, name TEXT UNIQUE COLLATE NOCASE,
                topic INTEGER DEFAULT 0, parent INTEGER REFERENCES queues(id) ON DELETE CASCADE);
            CREATE TABLE messages(id INTEGER PRIMARY KEY, queue INTEGER REFERENCES queues(id) ON DELETE CASCADE,
                payload BLOB, locked INTEGER DEFAULT 0, token BLOB, until_ms INTEGER, expires INTEGER,
                attempts INTEGER DEFAULT 0, dead INTEGER DEFAULT 0, reason TEXT, description TEXT);
            INSERT INTO queues VALUES (1,'Events',1,NULL),(2,'events/Subscriptions/audit',0,1),
                (3,'events/Subscriptions/audit/other',0,1);
            INSERT INTO messages(queue,payload) VALUES(3,x'01');
            PRAGMA user_version=3;
        ").execute(&db).await?;
        let broker = Broker::init(db.clone()).await?;
        assert!(
            broker
                .queue("events/Subscriptions/audit/other")
                .await?
                .is_none()
        );
        assert!(broker.publish(1, vec![2], None).await?);
        let copies: Vec<(i64, Vec<u8>)> =
            sqlx::query_as("SELECT queue,payload FROM messages ORDER BY id")
                .fetch_all(&db)
                .await?;
        assert_eq!(copies, [(3, vec![1]), (2, vec![2])]);
        let reopened = Broker::init(db.clone()).await?;
        assert!(reopened.delete("events", None).await?);
        let remaining: Vec<(i64, Vec<u8>)> = sqlx::query_as("SELECT queue,payload FROM messages")
            .fetch_all(&db)
            .await?;
        assert_eq!(remaining, [(3, vec![1])]);
        Ok(())
    }
}
