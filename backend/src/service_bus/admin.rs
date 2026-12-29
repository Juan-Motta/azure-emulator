//! Local Atom management subset used by ServiceBusAdministrationClient.
use super::{Broker, cbs, valid_name};
use axum::{
    Router,
    extract::{Request, State},
    http::{Method, StatusCode as Status, header},
    response::{IntoResponse, Response},
};

const ATOM: &str = "http://www.w3.org/2005/Atom";
const SB: &str = "http://schemas.microsoft.com/netservices/2010/10/servicebus/connect";

pub(super) fn router(broker: Broker, port: u16) -> Router {
    Router::new().fallback(handle).with_state((broker, port))
}

fn entry(path: &str, kind: &str) -> String {
    let name = path.rsplit('/').next().unwrap();
    // Entity names are restricted to ASCII letters, digits, dot, dash and underscore.
    format!(
        r#"<entry xmlns="{ATOM}"><title>{name}</title><content type="application/xml"><{kind}Description xmlns="{SB}"/></content></entry>"#
    )
}

fn atom(status: Status, body: String) -> Response {
    (
        status,
        [(header::CONTENT_TYPE, "application/atom+xml; charset=utf-8")],
        body,
    )
        .into_response()
}

fn default_rule(rule: roxmltree::Node<'_, '_>) -> bool {
    let mut fields = rule.children().filter(|c| c.is_element());
    let Some(filter) = fields.next() else {
        return false;
    };
    filter.has_tag_name((SB, "Filter"))
        && filter.attribute(("http://www.w3.org/2001/XMLSchema-instance", "type"))
            == Some("TrueFilter")
        && filter
            .children()
            .filter(|c| c.is_element())
            .all(|c| match c.tag_name().name() {
                "SqlExpression" => c.text() == Some("1=1"),
                "Parameters" => !c.children().any(|p| p.is_element()),
                _ => false,
            })
        && fields
            .next()
            .is_some_and(|n| n.has_tag_name((SB, "Name")) && n.text() == Some("$Default"))
        && fields.next().is_none()
}

fn check_defaults(bytes: &[u8]) -> Result<&'static str, Status> {
    let xml = std::str::from_utf8(bytes).map_err(|_| Status::BAD_REQUEST)?;
    let doc = roxmltree::Document::parse(xml).map_err(|_| Status::BAD_REQUEST)?;
    let description = doc
        .descendants()
        .find(|n| n.tag_name().namespace() == Some(SB))
        .ok_or(Status::BAD_REQUEST)?;
    let kind = match description.tag_name().name() {
        "QueueDescription" => "Queue",
        "TopicDescription" => "Topic",
        "SubscriptionDescription" => "Subscription",
        _ => return Err(Status::BAD_REQUEST),
    };
    for property in description.children().filter(|n| n.is_element()) {
        let value = property.text().unwrap_or("").trim();
        let supported = match property.tag_name().name() {
            "DefaultRuleDescription" if kind == "Subscription" && default_rule(property) => {
                continue;
            }
            "DeadLetteringOnFilterEvaluationExceptions" if kind == "Subscription" => {
                value == "true"
            }
            "FilteringMessagesBeforePublishing"
            | "SupportOrdering"
            | "EnableSubscriptionPartitioning"
                if kind == "Topic" =>
            {
                value == "false"
            }
            "LockDuration" => value == "PT1M",
            "MaxSizeInMegabytes" => value == "1024",
            "MaxDeliveryCount" => value == "10",
            "EnableBatchedOperations" => value == "true",
            "Status" => value == "Active",
            "AuthorizationRules" => value.is_empty(),
            "RequiresDuplicateDetection"
            | "RequiresSession"
            | "DeadLetteringOnMessageExpiration"
            | "IsAnonymousAccessible"
            | "EnablePartitioning"
            | "EnableExpress" => value == "false",
            _ => false,
        };
        if !supported || property.children().any(|c| c.is_element()) {
            return Err(Status::NOT_IMPLEMENTED);
        }
    }
    Ok(kind)
}

async fn handle(
    State((broker, port)): State<(Broker, u16)>,
    req: Request,
) -> Result<Response, Status> {
    let (parts, mut body) = req.into_parts();
    let token = parts
        .headers
        .get(header::AUTHORIZATION)
        .and_then(|v| v.to_str().ok())
        .ok_or(Status::UNAUTHORIZED)?;
    if !cbs::admin(token, port) {
        return Err(Status::UNAUTHORIZED);
    }
    let path = parts
        .uri
        .path()
        .strip_prefix('/')
        .ok_or(Status::BAD_REQUEST)?;
    let failure = |_| Status::INTERNAL_SERVER_ERROR;
    let collection = match path {
        "$Resources/queues" => Some(("Queue", None)),
        "$Resources/topics" => Some(("Topic", None)),
        _ => path
            .split_once('/')
            .filter(|(topic, tail)| valid_name(topic) && tail.eq_ignore_ascii_case("subscriptions"))
            .map(|(topic, _)| ("Subscription", Some(topic))),
    };
    if let Some((kind, parent)) = collection
        && parts.method == Method::GET
    {
        let (mut skip, mut top) = (0u32, 100u32);
        for (k, v) in form_urlencoded::parse(parts.uri.query().unwrap_or("").as_bytes()) {
            match k.as_ref() {
                "$skip" => skip = v.parse().map_err(|_| Status::BAD_REQUEST)?,
                "$top" => top = v.parse().map_err(|_| Status::BAD_REQUEST)?,
                "api-version" | "enrich" => {}
                _ => return Err(Status::NOT_IMPLEMENTED),
            }
        }
        if !(1..=100).contains(&top) {
            return Err(Status::BAD_REQUEST);
        }
        let mut conn = broker.db.acquire().await.map_err(failure)?;
        let parent: Option<i64> = if let Some(topic) = parent {
            Some(
                sqlx::query_scalar("SELECT id FROM queues WHERE name=? AND topic=1")
                    .bind(topic)
                    .fetch_optional(&mut *conn)
                    .await
                    .map_err(failure)?
                    .ok_or(Status::NOT_FOUND)?,
            )
        } else {
            None
        };
        let names = sqlx::query_scalar::<_, String>(
            "SELECT name FROM queues WHERE parent IS ? AND topic=? AND quarantined=0 ORDER BY name LIMIT ? OFFSET ?",
        )
        .bind(parent)
        .bind(kind == "Topic")
        .bind(top)
        .bind(skip)
        .fetch_all(&mut *conn)
        .await
        .map_err(failure)?;
        drop(conn);
        let mut feed = format!(r#"<feed xmlns="{ATOM}">"#);
        for name in names {
            feed.push_str(&entry(&name, kind));
        }
        feed.push_str("</feed>");
        return Ok(atom(Status::OK, feed));
    }
    let sub = super::subscription(path);
    if !valid_name(path) && sub.is_none() {
        return Err(Status::BAD_REQUEST);
    }
    match parts.method {
        Method::PUT => {
            if parts.headers.contains_key(header::IF_MATCH) {
                return Err(Status::NOT_IMPLEMENTED);
            }
            let bytes = crate::storage::read_body(&mut body, 64 * 1024)
                .await
                .map_err(|err| err.0)?;
            let kind = check_defaults(&bytes)?;
            if (kind == "Subscription") != sub.is_some() {
                return Err(Status::BAD_REQUEST);
            }
            create(&broker, path, kind == "Topic", None).await?;
            Ok(atom(Status::CREATED, entry(path, kind)))
        }
        Method::GET => {
            let (name, topic): (String, bool) =
                sqlx::query_as("SELECT name,topic FROM queues WHERE name=?")
                    .bind(path)
                    .fetch_optional(&broker.db)
                    .await
                    .map_err(failure)?
                    .ok_or(Status::NOT_FOUND)?;
            let kind = if topic {
                "Topic"
            } else if sub.is_some() {
                "Subscription"
            } else {
                "Queue"
            };
            Ok(atom(Status::OK, entry(&name, kind)))
        }
        Method::DELETE => {
            delete(broker, path, None).await?;
            Ok(Status::OK.into_response())
        }
        _ => Err(Status::METHOD_NOT_ALLOWED),
    }
}

pub(super) async fn create(
    broker: &Broker,
    path: &str,
    is_topic: bool,
    parent_id: Option<i64>,
) -> Result<(), Status> {
    let mut conn = broker
        .db
        .acquire()
        .await
        .map_err(|_| Status::INTERNAL_SERVER_ERROR)?;
    insert(&mut conn, path, is_topic, parent_id)
        .await
        .map(|_| ())
}

pub(super) async fn insert(
    conn: &mut sqlx::SqliteConnection,
    path: &str,
    is_topic: bool,
    parent_id: Option<i64>,
) -> Result<i64, Status> {
    let result = if let Some((topic, _)) = super::subscription(path) {
        sqlx::query(
            "INSERT INTO queues(name,parent) SELECT ?1,id FROM queues
             WHERE topic=1 AND name=?2 AND (?3 IS NULL OR id=?3)",
        )
        .bind(path)
        .bind(topic)
        .bind(parent_id)
        .execute(conn)
        .await
    } else {
        sqlx::query("INSERT INTO queues(name,topic) VALUES(?,?)")
            .bind(path)
            .bind(is_topic)
            .execute(conn)
            .await
    };
    match result {
        Ok(r) if r.rows_affected() == 0 => Err(if parent_id.is_some() {
            Status::PRECONDITION_FAILED
        } else {
            Status::NOT_FOUND
        }),
        Ok(r) => Ok(r.last_insert_rowid()),
        Err(sqlx::Error::Database(e)) if e.is_unique_violation() => Err(Status::CONFLICT),
        Err(_) => Err(Status::INTERNAL_SERVER_ERROR),
    }
}

pub(super) async fn delete(
    broker: Broker,
    path: &str,
    generation: Option<i64>,
) -> Result<(), Status> {
    // A disconnected HTTP client must not cancel notification after COMMIT.
    let name = path.to_owned();
    let deleted = tokio::spawn(async move { broker.delete(&name, generation).await })
        .await
        .map_err(|_| Status::INTERNAL_SERVER_ERROR)?
        .map_err(|_| Status::INTERNAL_SERVER_ERROR)?;
    if !deleted {
        return Err(if generation.is_some() {
            Status::PRECONDITION_FAILED
        } else {
            Status::NOT_FOUND
        });
    }

    Ok(())
}
