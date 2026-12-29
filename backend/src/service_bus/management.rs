use super::{Broker, Result, store::Outcome};
use fe2o3_amqp_types::{
    definitions::{Error, ErrorCondition},
    messaging::{
        AmqpValue, ApplicationProperties, DeliveryState, Message, Properties, Rejected,
        message::__private::{Deserializable, Serializable},
    },
    primitives::{Array, SimpleValue, Timestamp, Value},
};
use uuid::Uuid;

const LOST: &str = "com.microsoft:message-lock-lost";

pub(super) fn lost() -> DeliveryState {
    DeliveryState::Rejected(Rejected {
        error: Some(Error::new(
            ErrorCondition::Custom(LOST.into()),
            "Lock lost".to_string(),
            None,
        )),
    })
}

pub(super) fn outcome(state: Option<&DeliveryState>) -> Result<Outcome> {
    match state {
        Some(DeliveryState::Accepted(_)) => Ok(Outcome::Complete),
        Some(DeliveryState::Modified(m)) if m.undeliverable_here != Some(true) => {
            Ok(Outcome::Abandon)
        }
        Some(DeliveryState::Released(_)) => Ok(Outcome::Abandon),
        Some(DeliveryState::Rejected(Rejected { error: Some(error) }))
            if error.condition == ErrorCondition::Custom("com.microsoft:dead-letter".into()) =>
        {
            let field = |name: &str| {
                error.info.as_ref()?.iter().find_map(|(k, v)| match v {
                    Value::String(value) if k.as_str() == name => Some(value.clone()),
                    _ => None,
                })
            };
            Ok(Outcome::DeadLetter(
                field("DeadLetterReason"),
                field("DeadLetterErrorDescription"),
            ))
        }
        _ => Err("unsupported disposition".into()),
    }
}

pub(super) async fn renew(broker: &Broker, queue: i64, dead: bool, body: &[u8]) -> Result<Vec<u8>> {
    let Deserializable(request): Deserializable<Message<AmqpValue<Value>>> =
        serde_amqp::from_slice(body)?;
    let props = request
        .application_properties
        .ok_or("missing management properties")?;
    if !matches!(props.get("operation"),Some(SimpleValue::String(op)) if op=="com.microsoft:renew-lock")
    {
        return Err("unsupported management operation".into());
    }
    let Value::Map(map) = request.body.0 else {
        return Err("expected map".into());
    };
    let Some(Value::Array(tokens)) = map.get(&Value::String("lock-tokens".into())) else {
        return Err("missing tokens".into());
    };
    let [Value::Uuid(token)] = tokens.0.as_slice() else {
        return Err("expected one lock token".into());
    };
    let until = broker
        .renew(queue, dead, Uuid::from_bytes(*token.as_inner()))
        .await?;
    let mut properties = ApplicationProperties::builder()
        .insert("statusCode", if until.is_some() { 200i32 } else { 410i32 })
        .build();
    if until.is_none() {
        properties.insert("errorCondition".into(), SimpleValue::String(LOST.into()));
        properties.insert(
            "statusDescription".into(),
            SimpleValue::String("Lock lost".into()),
        );
    }
    let mut result = std::collections::BTreeMap::new();
    if let Some(ms) = until {
        result.insert("expirations", Array(vec![Timestamp::from_milliseconds(ms)]));
    }
    let response = Message::builder()
        .properties(Properties {
            correlation_id: request.properties.and_then(|p| p.message_id),
            ..Default::default()
        })
        .application_properties(properties)
        .body(AmqpValue(result))
        .build();
    Ok(serde_amqp::to_vec(&Serializable(response))?)
}

// Rhea (Node) sends string keys in Rejected.error.info, where AMQP expects symbols.
// Normalize only that map; let the regular decoder validate the whole disposition.
pub(super) fn node_disposition(
    bytes: &[u8],
) -> Result<fe2o3_amqp_types::performatives::Performative> {
    let mut value: Value = serde_amqp::from_slice(bytes)?;
    let mut field = &mut value;
    for index in [4, 0, 2] {
        let Value::Described(d) = field else {
            return Err("expected AMQP composite".into());
        };
        let Value::List(fields) = &mut d.value else {
            return Err("expected AMQP fields".into());
        };
        field = fields.get_mut(index).ok_or("missing error info")?;
    }
    let Value::Map(info) = field else {
        return Err("expected error info".into());
    };
    for (key, val) in std::mem::take(info) {
        let Value::String(name) = key else {
            return Err("expected string key".into());
        };
        info.insert(Value::Symbol(name.into()), val);
    }
    Ok(serde_amqp::from_slice(&serde_amqp::to_vec(&value)?)?)
}
