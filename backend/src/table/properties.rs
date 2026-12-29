use super::{Error, MAX_BYTES, Object, Result, StatusCode, Uuid, Value};
use base64::{Engine, engine::general_purpose::STANDARD};
use chrono::{DateTime, Datelike, SecondsFormat, TimeDelta, Utc};
use std::time::SystemTime;

const INVALID: Error = Error(StatusCode::BAD_REQUEST, "InvalidValueType");
const TYPE: &str = "@odata.type";

fn check_annotation(data: &Object, field: &str, kind: &Value) -> Result<()> {
    if !data.contains_key(field) || field.contains('@') || !kind.is_string() {
        return Err(INVALID);
    }
    Ok(())
}

pub(super) fn prepare(data: &mut Object) -> Result<()> {
    data.remove("Timestamp");
    data.remove("Timestamp@odata.type");
    data.retain(|name, _| !name.starts_with("odata."));
    // A merge must not change the type of an existing field without its value.
    let mut nulls = Vec::new();
    for (name, value) in data.iter() {
        if let Some(field) = name.strip_suffix(TYPE) {
            check_annotation(data, field, value)?;
        }
        if value.is_null() {
            nulls.push(name.clone());
        }
    }
    for name in nulls {
        data.remove(&name);
        data.remove(&format!("{name}{TYPE}"));
    }
    Ok(())
}

pub(super) fn timestamp(previous: Option<&Object>) -> Result<String> {
    let mut now: DateTime<Utc> = SystemTime::now().into();
    if let Some(old) = previous {
        let last = DateTime::parse_from_rfc3339(old["Timestamp"].as_str().ok_or(INVALID)?)
            .map_err(|_| INVALID)?;
        now = now.max(last.to_utc() + TimeDelta::microseconds(1));
    }
    Ok(now.to_rfc3339_opts(SecondsFormat::Micros, true))
}

pub(super) fn validate(data: &mut Object) -> Result<()> {
    let mut count = 0;
    let mut bytes = 8; // Server timestamp. Type annotations are not properties.
    let mut dates = Vec::new();
    for (name, value) in data.iter() {
        if let Some(field) = name.strip_suffix(TYPE) {
            check_annotation(data, field, value)?;
            continue;
        }
        if matches!(name.as_str(), "Timestamp" | "odata.etag") {
            continue;
        }
        if name.is_empty() || name.contains('@') {
            return Err(Error(StatusCode::BAD_REQUEST, "PropertyNameInvalid"));
        }
        let units = name.encode_utf16().count();
        if units > 255 {
            return Err(Error(StatusCode::BAD_REQUEST, "PropertyNameTooLong"));
        }
        let kind = data.get(&format!("{name}{TYPE}")).and_then(Value::as_str);
        if matches!(name.as_str(), "PartitionKey" | "RowKey") {
            if kind.is_some_and(|k| k != "Edm.String") {
                return Err(INVALID);
            }
        } else {
            count += 1;
            if count > 252 {
                return Err(Error(StatusCode::BAD_REQUEST, "TooManyProperties"));
            }
        }
        let size = if kind == Some("Edm.DateTime") {
            // SDKs expect UTC with a literal Z, not the submitted offset.
            let date = DateTime::parse_from_rfc3339(value.as_str().ok_or(INVALID)?)
                .map_err(|_| INVALID)?
                .to_utc();
            if !(1601..=9999).contains(&date.year())
                || date.timestamp_subsec_nanos() >= 1_000_000_000
            {
                return Err(INVALID);
            }
            dates.push((
                name.clone(),
                Value::String(date.to_rfc3339_opts(SecondsFormat::AutoSi, true)),
            ));
            8
        } else {
            value_size(value, kind)?
        };
        if size > 65536 {
            return Err(Error(StatusCode::BAD_REQUEST, "PropertyValueTooLarge"));
        }
        bytes += size + units * 2;
        if bytes > MAX_BYTES {
            return Err(Error(StatusCode::BAD_REQUEST, "EntityTooLarge"));
        }
    }
    data.extend(dates);
    Ok(())
}

fn value_size(value: &Value, kind: Option<&str>) -> Result<usize> {
    let string = || value.as_str().ok_or(INVALID);
    match kind {
        None | Some("Edm.String") if value.is_string() => Ok(string()?.encode_utf16().count() * 2),
        None | Some("Edm.Boolean") if value.is_boolean() => Ok(1),
        None | Some("Edm.Int32") if value.as_i64().is_some_and(|n| i32::try_from(n).is_ok()) => {
            Ok(4)
        }
        None if value.is_f64() => Ok(8),
        Some("Edm.Double")
            if value.is_number()
                || matches!(value.as_str(), Some("NaN" | "Infinity" | "-Infinity")) =>
        {
            Ok(8)
        }
        Some("Edm.Int64") if string()?.parse::<i64>().is_ok() => Ok(8),
        Some("Edm.Guid") if Uuid::parse_str(string()?).is_ok() => Ok(16),
        Some("Edm.Binary") => STANDARD
            .decode(string()?)
            .map(|v| v.len())
            .map_err(|_| INVALID),
        _ => Err(INVALID),
    }
}
