//! A deliberately small SELECT grammar. Client text never becomes SQLite SQL.
use super::*;
use futures_util::TryStreamExt;
use sha2::{Digest, Sha256};

// Overlapping paths can select the same large subtree multiple times.
#[derive(serde::Serialize)]
#[serde(untagged)]
enum Projection<'a> {
    Value(&'a Value),
    Fields(std::collections::BTreeMap<&'a str, &'a Value>),
}

struct Query<'a> {
    fields: Vec<&'a str>,
    value: bool,
    top: usize,
    filters: Vec<(&'a str, &'a str, Value)>,
}

fn word<'a>(input: &mut &'a str) -> Result<&'a str> {
    let s = input.trim_start();
    let end = s
        .find(|c: char| !c.is_ascii_alphanumeric() && c != '_')
        .unwrap_or(s.len());
    if end == 0 || s.as_bytes()[0].is_ascii_digit() {
        return Err(BAD);
    }
    *input = &s[end..];
    Ok(&s[..end])
}

fn take(input: &mut &str, token: &str) -> bool {
    if let Some(rest) = input.trim_start().strip_prefix(token) {
        *input = rest;
        return true;
    }
    false
}

fn keyword(input: &mut &str, name: &str) -> bool {
    let mut rest = *input;
    if word(&mut rest).is_ok_and(|s| s.eq_ignore_ascii_case(name)) {
        *input = rest;
        return true;
    }
    false
}

fn field<'a>(input: &mut &'a str) -> Result<&'a str> {
    let s = input.trim_start();
    word(input)?;
    while input.starts_with('.') {
        *input = &input[1..];
        if input.starts_with(char::is_whitespace) {
            return Err(BAD);
        }
        word(input)?;
    }
    Ok(&s[..s.len() - input.len()])
}

fn literal(input: &mut &str, params: &[Value]) -> Result<Value> {
    let s = input.trim_start();
    if let Some(rest) = s.strip_prefix('@') {
        if rest.starts_with(char::is_whitespace) {
            return Err(BAD);
        }
        *input = rest;
        let name = word(input)?;
        let mut values = params
            .iter()
            .filter(|p| p["name"].as_str().and_then(|n| n.strip_prefix('@')) == Some(name));
        let v = values.next().and_then(|p| p.get("value")).ok_or(BAD)?;
        if values.next().is_some() || v.is_array() || v.is_object() {
            return Err(BAD);
        }
        return Ok(v.clone());
    }
    if let Some(quote @ ('\'' | '"')) = s.chars().next() {
        // Normalize only the delimiters and apostrophes. JSON handles Unicode and escapes.
        let mut quoted = String::from("\"");
        let mut chars = s[1..].chars();
        while let Some(c) = chars.next() {
            match c {
                c if c == quote => {
                    quoted.push('"');
                    *input = chars.as_str();
                    return serde_json::from_str(&quoted).map_err(|_| BAD);
                }
                '\\' => {
                    let escaped = chars.next().ok_or(BAD)?;
                    if escaped != '\'' {
                        quoted.push('\\');
                    }
                    quoted.push(escaped);
                }
                '"' => quoted.push_str("\\\""),
                _ => quoted.push(c),
            }
        }
        return Err(BAD);
    }
    let mut values = serde_json::Deserializer::from_str(s).into_iter::<Value>();
    let value = values.next().ok_or(BAD)?.map_err(|_| BAD)?;
    if value.is_array() || value.is_object() {
        return Err(BAD);
    }
    *input = &s[values.byte_offset()..];
    Ok(value)
}

impl<'a> Query<'a> {
    fn parse(spec: &'a Value) -> Result<Self> {
        let mut s = spec["query"].as_str().ok_or(BAD)?.trim();
        let params = match spec.get("parameters") {
            None | Some(Value::Null) => &[][..],
            Some(v) => v.as_array().ok_or(BAD)?.as_slice(),
        };
        if !keyword(&mut s, "SELECT") {
            return Err(BAD);
        }
        let top = if keyword(&mut s, "TOP") {
            usize::try_from(literal(&mut s, params)?.as_u64().ok_or(BAD)?).map_err(|_| BAD)?
        } else {
            usize::MAX
        };
        let value = keyword(&mut s, "VALUE");
        let mut fields = Vec::new();
        if value || !take(&mut s, "*") {
            loop {
                if fields.len() == 32 {
                    return Err(BAD);
                }
                fields.push(field(&mut s)?);
                if value || !take(&mut s, ",") {
                    break;
                }
            }
        }
        if !keyword(&mut s, "FROM") {
            return Err(BAD);
        }
        let alias = word(&mut s)?;
        let path = |f: &'a str| {
            f.strip_prefix(alias)
                .and_then(|s| s.strip_prefix('.'))
                .ok_or(BAD)
        };
        let mut names = std::collections::HashSet::new();
        for f in &mut fields {
            *f = path(f)?;
            if !names.insert(f.rsplit('.').next().ok_or(BAD)?) {
                return Err(BAD);
            }
        }
        let mut filters = Vec::new();
        if keyword(&mut s, "WHERE") {
            loop {
                let field = path(field(&mut s)?)?;
                let op = ["!=", "<>", ">=", "<=", "=", ">", "<"]
                    .into_iter()
                    .find(|op| take(&mut s, op))
                    .ok_or(BAD)?;
                if filters.len() == 32 {
                    return Err(BAD);
                }
                filters.push((field, op, literal(&mut s, params)?));
                if !keyword(&mut s, "AND") {
                    break;
                }
            }
        }
        if !s.trim().is_empty() {
            return Err(BAD);
        }
        Ok(Self {
            fields,
            value,
            top,
            filters,
        })
    }

    fn project<'b>(&'b self, doc: &'b Value) -> Option<Projection<'b>> {
        let get = |path: &str| path.split('.').try_fold(doc, |v, part| v.get(part));
        for &(path, op, ref rhs) in &self.filters {
            let lhs = get(path)?;
            let order = match (lhs, rhs) {
                (Value::Number(a), Value::Number(b)) => match (a.as_i128(), b.as_i128()) {
                    (Some(x), Some(y)) => x.cmp(&y),
                    (left, right) => {
                        let (x, y) = (a.as_f64()?, b.as_f64()?);
                        // Break ties caused by rounding a large integer to the other operand’s float.
                        x.partial_cmp(&y)?.then_with(|| {
                            left.unwrap_or(x as i128).cmp(&right.unwrap_or(y as i128))
                        })
                    }
                },
                (Value::String(a), Value::String(b)) => a.cmp(b),
                (Value::Bool(a), Value::Bool(b)) => a.cmp(b),
                (Value::Null, Value::Null) => std::cmp::Ordering::Equal,
                _ => return None,
            };
            if !match op {
                "=" => order.is_eq(),
                "!=" | "<>" => !order.is_eq(),
                ">" => order.is_gt(),
                "<" => order.is_lt(),
                ">=" => order.is_ge(),
                _ => order.is_le(),
            } {
                return None;
            }
        }
        if self.fields.is_empty() {
            return Some(Projection::Value(doc));
        }
        if self.value {
            return get(self.fields[0]).map(Projection::Value);
        }
        let mut result = std::collections::BTreeMap::new();
        for path in &self.fields {
            if let Some(v) = get(path) {
                result.insert(path.rsplit('.').next()?, v);
            }
        }
        Some(Projection::Fields(result))
    }
}

fn flag(p: &Parts, name: &str) -> bool {
    crate::config_tls::unique(&p.headers, name).is_some_and(|v| v.eq_ignore_ascii_case("true"))
}

const PLAN: &str = "x-ms-cosmos-is-query-plan-request";
const QUERY: &str = "x-ms-documentdb-isquery";
const MEDIA: &str = "application/query+json";

pub(super) fn requested(p: &Parts) -> bool {
    p.headers.contains_key(QUERY)
        || p.headers.contains_key(PLAN)
        || p.headers.get_all(header::CONTENT_TYPE).iter().any(|v| {
            v.to_str().is_ok_and(|s| {
                s.split(';')
                    .next()
                    .is_some_and(|mime| mime.trim().eq_ignore_ascii_case(MEDIA))
            })
        })
}

const MAX_PAGE: usize = 4 * 1024 * 1024;
const MAX_SCAN_ROWS: usize = 128;
const MAX_SCAN_BYTES: usize = 4 * 1024 * 1024;

struct Page(Vec<u8>);

impl Page {
    fn suffix(count: usize) -> String {
        format!(r#"],"_count":{count}}}"#)
    }

    fn push(&mut self, value: Projection<'_>, count: usize) -> Result<bool> {
        // Roll back a partial item so the next page can retry it.
        let start = self.0.len();
        if count > 0 {
            self.0.push(b',');
        }
        if let Err(error) = serde_json::to_writer(&mut *self, &value)
            && error.io_error_kind() != Some(std::io::ErrorKind::WriteZero)
        {
            return Err(INTERNAL);
        }
        if self.0.len() + Self::suffix(count + 1).len() > MAX_PAGE {
            if count == 0 {
                return Err(StatusCode::PAYLOAD_TOO_LARGE);
            }
            self.0.truncate(start);
            return Ok(false);
        }
        Ok(true)
    }
}

impl std::io::Write for Page {
    fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
        let len = bytes.len().min(MAX_PAGE - self.0.len());
        self.0.extend_from_slice(&bytes[..len]);
        Ok(len)
    }

    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

fn route(p: &Parts, parent: &Value, query: &Query<'_>) -> Result<(Option<String>, bool)> {
    let cross = flag(p, "x-ms-documentdb-query-enablecrosspartition")
        || p.headers
            .contains_key("x-ms-documentdb-partitionkeyrangeid");
    let explicit = p.headers.contains_key("x-ms-documentdb-partitionkey");
    let pk = if explicit {
        let (key, size) = documents::partition_header(p)?;
        if size > documents::partition_limit(parent) {
            return Err(BAD);
        }
        Some(key)
    } else {
        let path = partition_path(&parent["partitionKey"])?;
        let equality = query
            .filters
            .iter()
            .find(|(field, op, _)| *op == "=" && field.split('.').eq(path.split('/')));
        match equality {
            Some((_, _, key)) => {
                if key
                    .as_str()
                    .is_some_and(|s| s.len() > documents::partition_limit(parent))
                {
                    return Err(BAD);
                }
                Some(documents::partition(Some(key))?)
            }
            None if cross => None,
            None => return Err(BAD),
        }
    };
    // Bind the cursor to the container instance and the complete parameterized request.
    // Routing optimizations must not change a cross-partition cursor's scope.
    Ok((pk, cross && !explicit))
}

pub(super) async fn execute(
    pool: &SqlitePool,
    p: &Parts,
    body: &mut Body,
    db: &str,
    container: &str,
) -> Result<Response> {
    let plan = flag(p, PLAN);
    if plan == flag(p, QUERY)
        || p.headers.contains_key(header::IF_MATCH)
        || p.headers.contains_key(header::IF_NONE_MATCH)
        || !crate::config_tls::unique(&p.headers, "content-type")
            .is_some_and(|s| s.eq_ignore_ascii_case(MEDIA))
        || p.headers.contains_key("x-ms-documentdb-is-upsert")
        || p.headers
            .get("x-ms-documentdb-partitionkeyrangeid")
            .is_some_and(|r| r != "0")
        || p.headers.get_all("x-ms-continuation").iter().count() > 1
    {
        return Err(BAD);
    }
    let bytes = crate::storage::read_body(body, 64 * 1024)
        .await
        .map_err(|e| e.0)?;
    let spec: Value = serde_json::from_slice(&bytes).map_err(|_| BAD)?;
    let query = Query::parse(&spec)?;
    let mut tx = pool.begin().await.map_err(|_| INTERNAL)?;
    let parent = documents::container_info(&mut tx, db, container).await?;
    let rid = parent["_rid"].as_str().ok_or(INTERNAL)?;
    if plan {
        return Ok(gateway::json_response(
            StatusCode::OK,
            json!({
                "partitionedQueryExecutionInfoVersion":2,
                "queryInfo":{"hasSelectValue":query.value},
                "queryRanges":[{"min":"","max":"FF","isMinInclusive":true,"isMaxInclusive":false}]
            }),
        ));
    }
    let (pk, cross_scope) = route(p, &parent, &query)?;
    let scope_key = if cross_scope { None } else { pk.as_ref() };
    let scope = URL_SAFE_NO_PAD.encode(Sha256::digest(json!([rid, scope_key, spec]).to_string()));
    let (start, id, mut remaining) = if let Some(token) = p.headers.get("x-ms-continuation") {
        let raw = URL_SAFE_NO_PAD.decode(token.as_bytes()).map_err(|_| BAD)?;
        let (bound, start, id, n): (String, String, String, usize) =
            serde_json::from_slice(&raw).map_err(|_| BAD)?;
        if scope != bound || n > query.top {
            return Err(BAD);
        }
        (start, id, n)
    } else {
        (String::new(), String::new(), query.top)
    };
    let limit = page_size(p)? as usize;
    let sql = if pk.is_some() {
        "SELECT pk,id,body FROM cosmos_documents WHERE db=? AND container=? AND pk=? AND id>? ORDER BY id"
    } else {
        "SELECT pk,id,body FROM cosmos_documents WHERE db=? AND container=? AND (pk,id)>(?,?) ORDER BY pk,id"
    };
    let mut rows = sqlx::query_as::<_, (String, String, String)>(sql)
        .bind(db)
        .bind(container)
        .bind(pk.unwrap_or(start))
        .bind(id)
        .fetch(&mut *tx);
    let mut page = Page(format!(r#"{{"_rid":{},"Documents":["#, json!(rid)).into_bytes());
    let mut count = 0;
    let mut scanned = 0;
    let mut scanned_bytes = 0;
    let mut cursor = None;
    let mut more = false;
    while remaining > 0 {
        let Some((pk, id, body)) = rows.try_next().await.map_err(|_| INTERNAL)? else {
            break;
        };
        // Look ahead before issuing a continuation, but never consume an unreturned match.
        if scanned == MAX_SCAN_ROWS || scanned_bytes >= MAX_SCAN_BYTES {
            more = true;
            break;
        }
        scanned += 1;
        scanned_bytes += body.len();
        let doc = serde_json::from_str(&body).map_err(|_| INTERNAL)?;
        if let Some(value) = query.project(&doc) {
            if count == limit || !page.push(value, count)? {
                more = true;
                break;
            }
            remaining -= 1;
            count += 1;
        }
        // Non-matches advance the scan without consuming TOP or response space.
        cursor = Some((pk, id));
    }
    drop(rows);
    tx.commit().await.map_err(|_| INTERNAL)?;
    let token = if more {
        let (pk, id) = cursor.ok_or(INTERNAL)?;
        Some(URL_SAFE_NO_PAD.encode(json!([scope, pk, id, remaining]).to_string()))
    } else {
        None
    };
    page.0.extend_from_slice(Page::suffix(count).as_bytes());
    let response = ([(header::CONTENT_TYPE, "application/json")], page.0).into_response();
    feed_headers(response, count, token)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn sparse_scan_resumes_after_empty_pages_and_counts_only_matches_toward_top() {
        let pool = sqlx::sqlite::SqlitePoolOptions::new()
            .max_connections(1)
            .connect("sqlite::memory:")
            .await
            .unwrap();
        init(&pool).await.unwrap();
        // 128 small misses, three wide misses, then three matches. TOP must stop after two.
        sqlx::raw_sql(
            r#"INSERT INTO cosmos_databases VALUES('Store','{}');
            INSERT INTO cosmos_containers VALUES('Store','Items','{"_rid":"r","partitionKey":{"paths":["/key"]}}');
            WITH RECURSIVE ids(n) AS (VALUES(1) UNION ALL SELECT n+1 FROM ids WHERE n<134)
            INSERT INTO cosmos_documents
            SELECT 'Store','Items','1',printf('%03d',n),
                   json_object('id',printf('%03d',n),'key',1,'n',n,
                     'text',CASE WHEN n BETWEEN 129 AND 131 THEN hex(zeroblob(750000)) ELSE '' END)
            FROM ids;"#,
        )
        .execute(&pool)
        .await
        .unwrap();
        let (mut parts, _) = Request::post("/dbs/Store/colls/Items/docs")
            .header(QUERY, "true")
            .header(header::CONTENT_TYPE, MEDIA)
            .header("x-ms-documentdb-partitionkey", "[1]")
            .header("x-ms-max-item-count", "1")
            .body(())
            .unwrap()
            .into_parts();
        for (i, expected) in [json!([]), json!([]), json!(["132"]), json!(["133"])]
            .iter()
            .enumerate()
        {
            let mut body =
                Body::from(r#"{"query":"SELECT TOP 2 VALUE c.id FROM c WHERE c.n > 131"}"#);
            let response = execute(&pool, &parts, &mut body, "Store", "Items")
                .await
                .unwrap();
            let token = response.headers().get("x-ms-continuation").cloned();
            let data = axum::body::to_bytes(response.into_body(), MAX_PAGE)
                .await
                .unwrap();
            assert_eq!(
                &serde_json::from_slice::<Value>(&data).unwrap()["Documents"],
                expected
            );
            assert_eq!(token.is_some(), i < 3);
            if let Some(token) = token {
                assert_ne!(parts.headers.get("x-ms-continuation"), Some(&token));
                parts.headers.insert("x-ms-continuation", token);
            }
        }
    }

    fn project(query: &Query<'_>, doc: Value) -> Option<Value> {
        query
            .project(&doc)
            .map(|v| serde_json::to_value(v).unwrap())
    }

    #[test]
    fn quoted_strings_share_escape_rules() {
        for quote in ['\'', '"'] {
            let sql = format!(
                r#"SELECT VALUE c.id FROM c WHERE c.name = {quote}Jos\u00e9\'s \"desk\"\\\t\n\uD83D\uDE00{quote}"#
            );
            let spec = json!({"query":sql});
            let query = Query::parse(&spec).unwrap();
            assert_eq!(
                project(&query, json!({"id":1,"name":"José's \"desk\"\\\t\n😀"})),
                Some(json!(1))
            );
        }
        for invalid in [r"'\q'", r"'\u123'", r"'unterminated\'"] {
            let spec = json!({"query":format!("SELECT * FROM c WHERE c.id = {invalid}")});
            assert!(Query::parse(&spec).is_err());
        }
    }

    #[test]
    fn filters_distinguish_adjacent_integers_without_changing_decimal_order() {
        for (predicate, number, matches) in [
            ("= 9007199254740992", json!(9007199254740993_u64), false),
            ("> 9007199254740992.0", json!(9007199254740993_u64), true),
            ("< -9007199254740992", json!(-9007199254740993_i64), true),
            ("= 1.0", json!(1), true),
            ("< 1.5", json!(1), true),
        ] {
            let spec = json!({"query": format!("SELECT * FROM c WHERE c.n {predicate}")});
            let query = Query::parse(&spec).unwrap();
            assert_eq!(
                project(&query, json!({"n":number})).is_some(),
                matches,
                "{predicate}"
            );
        }
        let spec = json!({"query":"SELECT * FROM c WHERE c.n < @n",
            "parameters":[{"name":"@n","value":u64::MAX}]});
        let query = Query::parse(&spec).unwrap();
        assert!(project(&query, json!({"n":u64::MAX - 1})).is_some());
    }

    #[test]
    fn projections_parameters_and_json_types() {
        let spec = json!({"query":"select TOP @n x.id, x.meta.city FROM x WHERE x.price >= @min aNd x.meta.city = 'Lima'",
            "parameters":[{"name":"@min","value":5},{"name":"@n","value":2}]});
        let q = Query::parse(&spec).unwrap();
        assert_eq!(q.top, 2);
        assert_eq!(
            project(&q, json!({"id":"a","price":5,"meta":{"city":"Lima"}})),
            Some(json!({"id":"a","city":"Lima"}))
        );
        assert_eq!(
            project(&q, json!({"price":"6","meta":{"city":"Lima"}})),
            None
        );
        assert_eq!(project(&q, json!({"price":6})), None);
        let value = json!({"query":"SELECT VALUE c.tag FROM c"});
        let q = Query::parse(&value).unwrap();
        assert_eq!(project(&q, json!({})), None);
        assert_eq!(project(&q, json!({"tag":null})), Some(Value::Null));
    }

    #[test]
    fn unsupported_or_ambiguous_sql_does_not_return_partial_results() {
        for sql in [
            "DELETE FROM c",
            "SELECT * FROM c; DROP TABLE cosmos_documents",
            "SELECT * FROM c ORDER BY c.id",
            "SELECT * FROM c WHERE c.id = @missing",
            "SELECT c.id, c.other.id FROM c",
            "SELECT * FROM c WHERE c.id = @ id",
            "SELECT * FROM c WHERE c.id = 2 OR c.id = 3",
        ] {
            assert!(
                Query::parse(&json!({"query":sql,"parameters":[{"name":"@id","value":2}]}))
                    .is_err(),
                "{sql}"
            );
        }
    }
}
