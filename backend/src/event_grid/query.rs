use axum::http::Uri;

pub(super) fn valid_query(uri: &Uri, cloud: bool) -> bool {
    let expected = if cloud {
        "cloudEvent"
    } else {
        "EventGridEvent"
    };
    let mut version = false;
    let mut overload = false;
    for (name, value) in form_urlencoded::parse(uri.query().unwrap_or_default().as_bytes()) {
        match name.as_ref() {
            "api-version" if !version && value == "2018-01-01" => version = true,
            "overload" if !overload && value == expected => overload = true,
            _ => return false,
        }
    }
    version
}
