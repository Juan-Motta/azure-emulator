use super::Result;
use base64::{Engine, engine::general_purpose::STANDARD};
use fe2o3_amqp_types::{
    messaging::{
        AmqpValue, ApplicationProperties, Message, Properties,
        message::__private::{Deserializable, Serializable},
    },
    primitives::SimpleValue,
};
use hmac::{Hmac, Mac};
use sha2::Sha256;

// Match only the loopback listener. Verify the signature over the original
// encoded resource, not a normalized or reconstructed URL.
pub(super) fn local_path(address: &str, port: u16, implicit_port: u16) -> Option<&str> {
    let (authority, path) = address.split_once('/')?;
    let (host, requested) = match authority.split_once(':') {
        Some((host, value)) if value.bytes().all(|c| c.is_ascii_digit()) => {
            (host, value.parse::<u16>().ok()?)
        }
        None => (authority, implicit_port),
        _ => return None,
    };
    (matches!(host, "localhost" | "127.0.0.1") && requested == port).then_some(path)
}

fn signed_resource(token: &str) -> Option<(String, i64)> {
    let raw = token.strip_prefix("SharedAccessSignature ")?;
    let mut params =
        form_urlencoded::parse(raw.as_bytes()).collect::<std::collections::HashMap<_, _>>();
    if raw.split('&').count() != 4 || params.len() != 4 {
        return None;
    }
    let uri = params.remove("sr")?;
    let encoded = raw.split('&').find_map(|p| p.strip_prefix("sr="))?;
    let expiry = params.remove("se")?;
    if params.remove("skn")? != "RootManageSharedAccessKey" {
        return None;
    }
    let mut mac = Hmac::<Sha256>::new_from_slice(b"SAS_KEY_VALUE").ok()?;
    mac.update(format!("{encoded}\n{expiry}").as_bytes());
    mac.verify_slice(&STANDARD.decode(params.remove("sig")?.as_bytes()).ok()?)
        .ok()?;
    let time = expiry.parse().ok()?;
    (time > now()).then(|| (uri.into_owned(), time))
}

pub(super) fn admin(token: &str, port: u16) -> bool {
    let Some((uri, _)) = signed_resource(token) else {
        return false;
    };
    uri.strip_prefix("https://")
        .and_then(|a| local_path(a, port, port))
        == Some("")
}

fn verify(token: &str, audience: &str, port: u16) -> Option<(String, i64)> {
    let (uri, time) = signed_resource(token)?;
    // .NET signs the namespace, while Python and JavaScript sign the entity.
    let target = if let Some(root) = uri.strip_prefix("amqps://") {
        if !local_path(root, port, port)?.is_empty() {
            return None;
        }
        local_path(audience.strip_prefix("amqp://")?, port, port)?
    } else {
        let path = local_path(uri.strip_prefix("sb://")?, port, 5672)?;
        if !path.eq_ignore_ascii_case(local_path(audience.strip_prefix("sb://")?, port, 5672)?) {
            return None;
        }
        path
    };
    let name = target.to_ascii_lowercase();
    super::link_target(&name)?;
    Some((name, time))
}

pub(super) fn authorize(body: &[u8], port: u16, grants: &mut super::Grants) -> Result<Vec<u8>> {
    let Deserializable(request): Deserializable<Message<AmqpValue<String>>> =
        serde_amqp::from_slice(body)?;
    let props = request
        .application_properties
        .ok_or("missing CBS properties")?
        .0;
    let grant = match (props.get("operation"), props.get("name"), props.get("type")) {
        (
            Some(SimpleValue::String(op)),
            Some(SimpleValue::String(name)),
            Some(SimpleValue::String(kind)),
        ) if op == "put-token"
            && matches!(kind.as_str(), "jwt" | "servicebus.windows.net:sastoken") =>
        {
            verify(&request.body.0, name, port)
        }
        _ => None,
    };
    let (status, desc) = if let Some((name, until)) = grant {
        grants.retain(|_, time| *time > now());
        if grants.len() >= 128 && !grants.contains_key(&name) {
            return Err("too many grants".into());
        }
        grants.insert(name, until);
        (202, "Accepted")
    } else {
        (401, "Unauthorized")
    };
    let response = Message::builder()
        .properties(Properties {
            correlation_id: request.properties.and_then(|p| p.message_id),
            ..Default::default()
        })
        .application_properties(
            ApplicationProperties::builder()
                .insert("status-code", status)
                .insert("status-description", desc.to_string())
                .build(),
        )
        .body(AmqpValue(""))
        .build();
    Ok(serde_amqp::to_vec(&Serializable(response))?)
}
pub(super) fn now() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs() as i64
}

#[cfg(test)]
mod tests {
    use super::*;

    fn token(scope: &str, expiry: i64) -> String {
        let uri: String = form_urlencoded::byte_serialize(scope.as_bytes()).collect();
        let mut mac = Hmac::<Sha256>::new_from_slice(b"SAS_KEY_VALUE").unwrap();
        mac.update(format!("{uri}\n{expiry}").as_bytes());
        let sig = STANDARD.encode(mac.finalize().into_bytes());
        let params = form_urlencoded::Serializer::new(String::new())
            .append_pair("sig", &sig)
            .finish();
        format!("SharedAccessSignature sr={uri}&se={expiry}&skn=RootManageSharedAccessKey&{params}")
    }
    fn verify(sas: &str, audience: &str) -> Option<i64> {
        super::verify(sas, audience, 5672).map(|(_, time)| time)
    }

    #[test]
    fn queue_tokens_do_not_grant_administration_or_other_queues() {
        let until = now() + 120;
        let queue = token("sb://localhost/invoices", until);
        assert_eq!(verify(&queue, "sb://localhost/invoices"), Some(until));
        assert_eq!(verify(&queue, "sb://localhost/orders"), None);
        assert!(!admin(&queue, 5300));
        let root = token("https://localhost/", until);
        assert!(admin(&root, 5300));
        assert!(!admin(&token("https://localhost/invoices", until), 5300));
        assert_eq!(verify(&root, "sb://localhost/orders"), None);
    }

    #[test]
    fn management_and_dead_letter_grants_are_not_queue_grants() {
        let expiry = now() + 120;
        for path in [
            "orders/$management",
            "orders/$DeadLetterQueue",
            "orders/$DeadLetterQueue/$management",
        ] {
            let uri = format!("sb://localhost/{path}");
            let (name, until) = super::verify(&token(&uri, expiry), &uri, 5672).unwrap();
            let grants = super::super::Grants::from([(name.clone(), until)]);
            assert!(super::super::authorized(&grants, &name));
            assert!(!super::super::authorized(&grants, "orders"));
            assert!(!super::super::authorized(&grants, "other/$management"));
        }
    }

    #[test]
    fn subscription_paths_must_end_after_the_name_or_a_protocol_suffix() {
        let base = "events/Subscriptions/audit";
        for suffix in [
            "/",
            "/other",
            "/Rules/custom",
            "/$management/other",
            "/$DeadLetterQueue/extra",
        ] {
            let path = format!("{base}{suffix}");
            assert!(super::super::subscription(&path).is_none(), "{path}");
            let uri = format!("sb://localhost/{path}");
            assert!(verify(&token(&uri, now() + 120), &uri).is_none(), "{path}");
        }
        for suffix in [
            "",
            "/$management",
            "/$DeadLetterQueue",
            "/$DeadLetterQueue/$management",
        ] {
            let path = format!("{base}{suffix}");
            assert_eq!(
                super::super::subscription(&path).is_some(),
                suffix.is_empty()
            );
            let uri = format!("sb://localhost/{path}");
            assert!(verify(&token(&uri, now() + 120), &uri).is_some(), "{path}");
        }
    }

    #[test]
    fn subscription_grants_are_scoped_to_a_single_path() {
        let uri = "sb://localhost/events/Subscriptions/audit";
        let sas = token(uri, now() + 120);
        let (name, until) = super::verify(&sas, uri, 5672).unwrap();
        let grants = super::super::Grants::from([(name, until)]);
        assert!(super::super::authorized(
            &grants,
            "events/subscriptions/audit/$management"
        ));
        for other in [
            "events",
            "events/subscriptions/billing",
            "other/subscriptions/audit",
        ] {
            assert!(!super::super::authorized(&grants, other));
            assert!(verify(&sas, &format!("sb://localhost/{other}")).is_none());
        }
    }

    #[test]
    fn scope_and_audience_must_match_the_listener() {
        let expiry = now() + 120;
        let queue = "sb://127.0.0.1:4567/orders";
        let sas = token(queue, expiry);
        assert_eq!(
            super::verify(&sas, "sb://localhost:4567/orders", 4567).map(|(_, time)| time),
            Some(expiry)
        );
        for other in [
            "sb://localhost:4568/orders",
            "sb://localhost/orders",
            "sb://localhost:4567/other",
            "sb://remote:4567/orders",
            "sb://localhost:4567/orders/extra",
        ] {
            assert_eq!(super::verify(&sas, other, 4567), None);
            assert_eq!(super::verify(&token(other, expiry), queue, 4567), None);
        }
    }

    #[test]
    fn dotnet_omits_the_listener_port_from_both_fields() {
        let expiry = now() + 120;
        let signed = token("amqps://localhost/", expiry);
        assert_eq!(
            super::verify(&signed, "amqp://localhost/orders", 15672).map(|(_, time)| time),
            Some(expiry)
        );
        assert_eq!(
            super::verify(&signed, "amqp://localhost:4567/orders", 15672),
            None
        );
        assert_eq!(
            super::verify(
                &token("amqps://localhost:4567/", expiry),
                "amqp://localhost/orders",
                15672
            ),
            None
        );
    }

    #[test]
    fn dotnet_namespace_allows_the_printed_ipv4_endpoint() {
        let expiry = now() + 120;
        let signed = token("amqps://127.0.0.1/", expiry);
        assert_eq!(verify(&signed, "amqp://127.0.0.1/orders"), Some(expiry));
    }

    #[test]
    fn signed_token_must_be_current_and_scoped_to_its_queue() {
        let queue = "sb://localhost/orders";
        let expiry = now() + 120;
        let valid = token(queue, expiry);
        assert_eq!(verify(&valid, queue), Some(expiry));
        assert_eq!(verify(&token(queue, now() - 1), queue), None);
        assert_eq!(verify(&token("sb://localhost/other", expiry), queue), None);
        assert_eq!(verify(&valid, "sb://localhost/other"), None);
        assert_eq!(
            verify(&format!("{valid}&sr=sb://localhost/orders"), queue),
            None
        );
    }
}
