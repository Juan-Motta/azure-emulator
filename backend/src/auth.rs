use axum::http::request::Parts;
use base64::{Engine, engine::general_purpose::STANDARD};
use hmac::{Hmac, Mac};
use sha2::Sha256;
use std::{collections::BTreeMap, time::SystemTime};

pub const ACCOUNT: &str = "devstoreaccount1";
// Public Azurite development key, not a secret.
pub const KEY: &str =
    "Eby8vdM02xNOcqFlqUwJPLlmEtlCDXJ1OUzFT50uSRZ6IFsuFq2UVErCz4I6tq/K1SZFPTOtr/KBHBeksoGMGw==";
pub type Query = BTreeMap<String, String>;

fn query(parts: &Parts) -> Option<Query> {
    let mut query = Query::new();
    for (name, value) in form_urlencoded::parse(parts.uri.query().unwrap_or_default().as_bytes()) {
        if query
            .insert(name.to_ascii_lowercase(), value.into_owned())
            .is_some()
        {
            return None;
        }
    }
    Some(query)
}

fn request_parts(parts: &Parts) -> Option<(Query, &str, &str)> {
    let headers = &parts.headers;
    let date = headers.get("x-ms-date").or_else(|| headers.get("date"))?;
    let time = httpdate::parse_http_date(date.to_str().ok()?).ok()?;
    let now = SystemTime::now();
    if now
        .duration_since(time)
        .or_else(|_| time.duration_since(now))
        .ok()?
        .as_secs()
        > 900
    {
        return None;
    }
    Some((
        query(parts)?,
        date.to_str().ok()?,
        headers.get("authorization")?.to_str().ok()?,
    ))
}

pub fn verify_table(parts: &Parts) -> Option<Query> {
    let (query, date, authorization) = request_parts(parts)?;
    let header = |key: &str| parts.headers.get(key).map_or(Some(""), |v| v.to_str().ok());
    let (mut signed, signature) =
        if let Some(sig) = authorization.strip_prefix("SharedKeyLite devstoreaccount1:") {
            (String::new(), sig)
        } else {
            let sig = authorization.strip_prefix("SharedKey devstoreaccount1:")?;
            (
                format!(
                    "{}\n{}\n{}\n",
                    parts.method,
                    header("content-md5")?,
                    header("content-type")?
                ),
                sig,
            )
        };
    signed.push_str(&table_lite(parts, &query, date));
    verify_signature(&signed, signature)?;
    Some(query)
}

fn table_lite(parts: &Parts, query: &Query, date: &str) -> String {
    let mut signed = format!("{date}\n/{ACCOUNT}{}", parts.uri.path());
    if let Some(comp) = query.get("comp") {
        signed.push_str(&format!("?comp={comp}"));
    }
    signed
}

pub fn verify(parts: &Parts) -> Option<Query> {
    let (query, _, authorization) = request_parts(parts)?;
    let signature = authorization.strip_prefix("SharedKey devstoreaccount1:")?;
    verify_signature(&canonical(parts, &query)?, signature)?;
    Some(query)
}

pub fn sign_storage(parts: &mut Parts) -> Option<()> {
    let date = httpdate::fmt_http_date(SystemTime::now());
    parts.headers.insert("x-ms-date", date.parse().ok()?);
    let signed = canonical(parts, &query(parts)?)?;
    authorize(parts, "SharedKey", &signed)
}

pub fn sign_table(parts: &mut Parts) -> Option<()> {
    let date = httpdate::fmt_http_date(SystemTime::now());
    parts.headers.insert("x-ms-date", date.parse().ok()?);
    let signed = table_lite(parts, &query(parts)?, &date);
    authorize(parts, "SharedKeyLite", &signed)
}

fn authorize(parts: &mut Parts, scheme: &str, signed: &str) -> Option<()> {
    let signature = STANDARD.encode(mac(signed)?.finalize().into_bytes());
    let value = format!("{scheme} {ACCOUNT}:{signature}");
    parts.headers.insert("authorization", value.parse().ok()?);
    Some(())
}

fn canonical(parts: &Parts, query: &Query) -> Option<String> {
    let headers = &parts.headers;
    let mut signed = parts.method.to_string();
    for name in [
        "content-encoding",
        "content-language",
        "content-length",
        "content-md5",
        "content-type",
        "date",
        "if-modified-since",
        "if-match",
        "if-none-match",
        "if-unmodified-since",
        "range",
    ] {
        signed.push('\n');
        if let Some(value) = headers.get(name) {
            if (name == "content-length" && value == "0")
                || (name == "date" && headers.contains_key("x-ms-date"))
            {
                continue;
            }
            signed.push_str(value.to_str().ok()?);
        }
    }
    let mut ms = BTreeMap::new();
    for (name, value) in headers {
        if name.as_str().starts_with("x-ms-")
            && ms
                .insert(name.as_str(), value.to_str().ok()?.trim())
                .is_some()
        {
            return None;
        }
    }
    for (name, value) in ms {
        signed.push_str(&format!("\n{name}:{value}"));
    }
    // The path-style emulator URL includes the account a second time.
    signed.push_str(&format!("\n/{ACCOUNT}{}", parts.uri.path()));
    for (name, value) in query {
        signed.push_str(&format!("\n{name}:{value}"));
    }
    Some(signed)
}

fn mac(signed: &str) -> Option<Hmac<Sha256>> {
    let mut mac = Hmac::<Sha256>::new_from_slice(&STANDARD.decode(KEY).ok()?).ok()?;
    mac.update(signed.as_bytes());
    Some(mac)
}

fn verify_signature(signed: &str, signature: &str) -> Option<()> {
    mac(signed)?
        .verify_slice(&STANDARD.decode(signature).ok()?)
        .ok()
}
