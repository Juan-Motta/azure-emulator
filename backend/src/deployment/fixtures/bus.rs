use super::{MAX_FILE, Object, Result, Unique};
use crate::service_bus::{self, Broker};
use serde::Deserialize;
use std::collections::HashSet;

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Bus {
    #[serde(default)]
    queues: Unique<Vec<String>>,
    #[serde(default)]
    topics: Unique<Object<Topic>>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Topic {
    #[serde(default)]
    subscriptions: Vec<String>,
    #[serde(default)]
    messages: Vec<String>,
}

impl Bus {
    pub(super) fn is_empty(&self) -> bool {
        self.queues.0.is_empty() && self.topics.0.is_empty()
    }

    pub(super) fn validate(&self, mut records: usize) -> Result<()> {
        let mut names = HashSet::new();
        let mut bytes = 0_u64;
        let queues = self
            .queues
            .0
            .iter()
            .map(|(name, messages)| (name, messages, 1));
        let topics = self
            .topics
            .0
            .iter()
            .map(|(name, Object(t))| (name, &t.messages, t.subscriptions.len().max(1)));
        for (name, messages, copies) in queues.chain(topics) {
            if !service_bus::valid_name(name) || !names.insert(name.to_ascii_lowercase()) {
                return Err("invalid or duplicate entity name".into());
            }
            // The parser already counted each input message once.
            records += messages.len() * (copies - 1);
            if records > super::limits::MAX_RECORDS {
                return Err("subscription copies exceed 10000 records".into());
            }
            for (i, text) in messages.iter().enumerate() {
                if text.len() > service_bus::MAX_TEXT {
                    return Err(
                        format!("message[{i}]: exceeds {} bytes", service_bus::MAX_TEXT).into(),
                    );
                }
                bytes += text.len() as u64 * copies as u64;
                if bytes > MAX_FILE {
                    return Err("message bodies including subscription copies exceed 16 MiB".into());
                }
            }
        }
        for (name, Object(topic)) in &self.topics.0 {
            let mut seen = HashSet::new();
            for sub in &topic.subscriptions {
                if service_bus::subscription(&format!("{name}/Subscriptions/{sub}")).is_none()
                    || !seen.insert(sub.to_ascii_lowercase())
                {
                    return Err("invalid or duplicate subscription".into());
                }
            }
        }
        Ok(())
    }

    pub(super) async fn apply(self, broker: &Broker) -> Result<()> {
        let mut tx = broker.begin_seed().await?;
        for (name, messages) in self.queues.0 {
            Broker::seed_entity(&mut tx, &name, None, messages)
                .await
                .map_err(|e| format!("serviceBus queue: {e}"))?;
        }
        for (name, Object(topic)) in self.topics.0 {
            Broker::seed_entity(&mut tx, &name, Some(topic.subscriptions), topic.messages)
                .await
                .map_err(|e| format!("serviceBus topic: {e}"))?;
        }
        tx.commit().await?;
        Ok(())
    }
}
