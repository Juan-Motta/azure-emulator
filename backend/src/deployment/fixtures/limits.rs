// Count before allocating maps and vectors. A small JSON file can contain
// millions of empty messages, resources or properties.
use serde::{
    Deserializer,
    de::{DeserializeSeed, Error, IgnoredAny, MapAccess, SeqAccess, Visitor},
};
use std::{collections::HashSet, fmt};

pub(super) const MAX_RECORDS: usize = 10_000;

#[derive(Default)]
struct Counts {
    resources: usize,
    records: usize,
    fields: usize,
}

pub(super) fn check(bytes: &[u8]) -> serde_json::Result<usize> {
    let mut counts = Counts::default();
    Level(&mut counts, Root).deserialize(&mut serde_json::Deserializer::from_slice(bytes))?;
    Ok(counts.records)
}

// The same budget applies at different depths in each service.
#[derive(Clone, Copy)]
enum Node {
    Root,
    Bus,
    Topics,
    Topic,
    Subscriptions,
    TopicMessages,
    Storage,
    Resource,
    Record,
    Scalar,
    Config,
    Setting,
    Metadata,
    Cosmos,
    Database,
    Container,
    ContainerOption,
    Document,
    Nested,
}
use Node::*;

struct Level<'a>(&'a mut Counts, Node);

impl<'de> DeserializeSeed<'de> for Level<'_> {
    type Value = ();

    fn deserialize<D: Deserializer<'de>>(self, input: D) -> Result<(), D::Error> {
        match self.1 {
            Resource | Database | Container | Topic => {
                self.0.resources += 1;
                if self.0.resources > 1000 {
                    return Err(D::Error::custom("fixtures exceed 1000 resources"));
                }
            }
            Record | Setting | Document => {
                self.0.records += 1;
                if self.0.records > MAX_RECORDS {
                    return Err(D::Error::custom("fixtures exceed 10000 records"));
                }
            }
            Scalar | Metadata | Nested => {
                self.0.fields += 1;
                if self.0.fields > 100000 {
                    return Err(D::Error::custom("fixtures exceed 100000 fields"));
                }
            }
            _ => {}
        }
        input.deserialize_any(self)
    }
}

impl<'de> Visitor<'de> for Level<'_> {
    type Value = ();

    fn expecting(&self, f: &mut fmt::Formatter) -> fmt::Result {
        f.write_str("a fixture")
    }

    fn visit_map<M: MapAccess<'de>>(self, mut map: M) -> Result<(), M::Error> {
        let child = match self.1 {
            Root => {
                while let Some(key) = map.next_key::<String>()? {
                    let section = match key.as_str() {
                        "appConfig" | "vault" => Config,
                        "cosmos" => Cosmos,
                        "serviceBus" => Bus,
                        _ => Storage,
                    };
                    map.next_value_seed(Level(self.0, section))?;
                }
                return Ok(());
            }
            Bus | Topic => {
                while let Some(key) = map.next_key::<String>()? {
                    let child = match (self.1, key.as_str()) {
                        (Bus, "queues") => Storage,
                        (Bus, "topics") => Topics,
                        (Topic, "subscriptions") => Subscriptions,
                        (Topic, "messages") => TopicMessages,
                        _ => return Err(M::Error::custom("unknown serviceBus field")),
                    };
                    map.next_value_seed(Level(self.0, child))?;
                }
                return Ok(());
            }
            Topics => Topic,
            Storage => Resource,
            Resource => Record,
            Record => Scalar,
            Setting => Metadata,
            Cosmos => Database,
            Database => Container,
            Container => ContainerOption,
            Metadata | Document | Nested => {
                // Value silently keeps the last occurrence of a repeated field.
                let mut seen = HashSet::new();
                let (child, duplicate) = if matches!(self.1, Metadata) {
                    (Scalar, "duplicate metadata field")
                } else {
                    (Nested, "duplicate document field")
                };
                while let Some(key) = map.next_key::<String>()? {
                    if !seen.insert(key) {
                        return Err(M::Error::custom(duplicate));
                    }
                    map.next_value_seed(Level(self.0, child))?;
                }
                return Ok(());
            }
            _ => return Err(M::Error::custom("expected scalar property")),
        };
        while map.next_key::<IgnoredAny>()?.is_some() {
            map.next_value_seed(Level(self.0, child))?;
        }
        Ok(())
    }

    fn visit_seq<S: SeqAccess<'de>>(self, mut seq: S) -> Result<(), S::Error> {
        let child = match self.1 {
            Resource | TopicMessages => Record,
            Subscriptions => Resource,
            Config => Setting,
            ContainerOption => Document,
            Nested => Nested,
            _ => return Err(S::Error::custom("expected scalar property or object")),
        };
        while seq.next_element_seed(Level(self.0, child))?.is_some() {}
        Ok(())
    }

    fn visit_str<E>(self, _: &str) -> Result<(), E> {
        Ok(())
    }
    fn visit_bool<E>(self, _: bool) -> Result<(), E> {
        Ok(())
    }
    fn visit_i64<E>(self, _: i64) -> Result<(), E> {
        Ok(())
    }
    fn visit_u64<E>(self, _: u64) -> Result<(), E> {
        Ok(())
    }
    fn visit_f64<E>(self, _: f64) -> Result<(), E> {
        Ok(())
    }
    fn visit_unit<E>(self) -> Result<(), E> {
        Ok(())
    }
}
