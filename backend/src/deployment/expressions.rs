use std::collections::BTreeMap;

type Strings = BTreeMap<String, String>;
const BAD: &str = "unsupported ARM expression";
const LIMIT: usize = 4096;

pub(super) fn resolve(text: &str, params: &Strings, vars: &Strings) -> Result<String, String> {
    Eval::new(params, vars).text(text, 0)
}

pub(super) fn dependency(text: &str, params: &Strings, vars: &Strings) -> Result<String, String> {
    let mut input = inner(text)?.strip_prefix("resourceId(").ok_or(BAD)?;
    let args = Eval::new(params, vars).args(&mut input, 1)?;
    let (kind, names) = args.split_first().ok_or(BAD)?;
    if !input.trim().is_empty()
        || names.is_empty()
        || kind.split('/').count() != names.len() + 1
        || kind.split('/').any(str::is_empty)
        || names.iter().any(|s| s.is_empty() || s.contains('/'))
    {
        return Err(BAD.into());
    }
    bounded(format!("{kind}:{}", names.join("/")))
}

fn inner(text: &str) -> Result<&str, String> {
    if text.len() > LIMIT {
        return Err(BAD.into());
    }
    text.strip_prefix('[')
        .and_then(|s| s.strip_suffix(']'))
        .map(str::trim)
        .ok_or_else(|| BAD.into())
}

fn bounded(s: String) -> Result<String, String> {
    if s.len() > LIMIT {
        return Err(BAD.into());
    }
    Ok(s)
}

struct Eval<'a> {
    params: &'a Strings,
    vars: &'a Strings,
    // Shared across variable references to bound wide expansions as well as cycles.
    remaining: usize,
}

impl<'a> Eval<'a> {
    fn new(params: &'a Strings, vars: &'a Strings) -> Self {
        Self {
            params,
            vars,
            remaining: 128,
        }
    }

    fn text(&mut self, text: &str, depth: usize) -> Result<String, String> {
        if !text.starts_with('[') {
            return bounded(text.into());
        }
        let mut input = inner(text)?;
        let value = self.value(&mut input, depth)?;
        if !input.trim().is_empty() {
            return Err(BAD.into());
        }
        Ok(value)
    }

    fn value(&mut self, input: &mut &str, depth: usize) -> Result<String, String> {
        if depth > 16 || self.remaining == 0 {
            return Err(BAD.into());
        }
        self.remaining -= 1;
        let text = input.trim_start();
        if let Some(mut rest) = text.strip_prefix('\'') {
            let mut out = String::new();
            loop {
                let (part, tail) = rest.split_once('\'').ok_or(BAD)?;
                out.push_str(part);
                let Some(next) = tail.strip_prefix('\'') else {
                    *input = tail;
                    return Ok(out);
                };
                out.push('\'');
                rest = next;
            }
        }
        let (name, rest) = text.split_once('(').ok_or(BAD)?;
        *input = rest;
        let args = self.args(input, depth + 1)?;
        let (first, other) = args.split_first().ok_or(BAD)?;
        match name {
            "parameters" if other.is_empty() => {
                let param = self
                    .params
                    .get(first)
                    .ok_or_else(|| format!("unknown parameter: {first}"))?;
                if param.len() > LIMIT {
                    return Err(BAD.into());
                }
                Ok(param.clone())
            }
            "variables" if other.is_empty() => {
                let raw = self
                    .vars
                    .get(first)
                    .ok_or_else(|| format!("unknown variable in ARM expression: {first}"))?;
                self.text(raw, depth + 1)
            }
            "split" if other.len() == 1 && !other[0].is_empty() => {
                let (digits, tail) = input
                    .trim_start()
                    .strip_prefix('[')
                    .and_then(|s| s.split_once(']'))
                    .ok_or(BAD)?;
                if !digits.bytes().all(|c| c.is_ascii_digit()) {
                    return Err(BAD.into());
                }
                let index = digits.parse::<usize>().map_err(|_| BAD)?;
                *input = tail;
                Ok(first.split(&other[0]).nth(index).ok_or(BAD)?.to_owned())
            }
            "concat" if !other.is_empty() => bounded(args.concat()),
            "format" if !other.is_empty() => interpolate(first, other),
            _ => Err(BAD.into()),
        }
    }

    fn args(&mut self, input: &mut &str, depth: usize) -> Result<Vec<String>, String> {
        let mut args = Vec::new();
        loop {
            args.push(self.value(input, depth)?);
            let tail = input.trim_start();
            if let Some(rest) = tail.strip_prefix(')') {
                *input = rest;
                return Ok(args);
            }
            *input = tail.strip_prefix(',').ok_or(BAD)?;
        }
    }
}

// Scan the template once: a substituted value is never a new placeholder.
fn interpolate(mut text: &str, args: &[String]) -> Result<String, String> {
    let mut out = String::new();
    while let Some(i) = text.find(['{', '}']) {
        out.push_str(&text[..i]);
        text = &text[i..];
        if text.starts_with("{{") || text.starts_with("}}") {
            out.push_str(&text[..1]);
            text = &text[2..];
        } else {
            let (digits, tail) = text
                .strip_prefix('{')
                .and_then(|s| s.split_once('}'))
                .ok_or(BAD)?;
            if !digits.bytes().all(|c| c.is_ascii_digit()) {
                return Err(BAD.into());
            }
            let index = digits.parse::<usize>().map_err(|_| BAD)?;
            out.push_str(args.get(index).ok_or(BAD)?);
            text = tail;
        }
        if out.len() > LIMIT {
            return Err(BAD.into());
        }
    }
    out.push_str(text);
    bounded(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names() {
        let params = Strings::from([("account".into(), "local".into())]);
        let vars = Strings::from([
            ("base".into(), "[parameters('account')]".into()),
            (
                "name".into(),
                "[concat(variables('base'), '/default')]".into(),
            ),
        ]);
        let eval = |s| resolve(s, &params, &vars).unwrap();
        assert_eq!(eval("plain"), "plain");
        assert_eq!(
            eval("[format('{0}/{1}', parameters('account'), 'default')]"),
            "local/default"
        );
        assert_eq!(
            eval("[format('{0}/{1}', variables('name'), concat('a''b', '{0}'))]"),
            "local/default/a'b{0}"
        );
    }

    #[test]
    fn dependencies() {
        let params = Strings::from([("account".into(), "local".into())]);
        let parse = |s| dependency(s, &params, &Strings::new());
        let id = "[resourceId('Microsoft.Storage/storageAccounts/blobServices', parameters('account'), 'default')]";
        assert_eq!(
            parse(id).unwrap(),
            "Microsoft.Storage/storageAccounts/blobServices:local/default"
        );
        for s in [
            "literal",
            "[parameters('account')]",
            "[resourceId('t/x')]",
            "[resourceId('t/x','a/b')]",
            "[resourceId('t/x','a')junk]",
        ] {
            assert!(parse(s).is_err(), "{s}");
        }
    }

    #[test]
    fn rejects_invalid_or_unbounded_expressions() {
        let vars = Strings::from([("a".into(), "[variables('a')]".into())]);
        assert!(
            resolve("[variables('missing')]", &Strings::new(), &vars)
                .unwrap_err()
                .contains("expression")
        );
        for s in [
            "[unknown()]",
            "[split('a/b', '/')]",
            "[split('a/b', '/')[2]]",
            "[split('a/b', '/')[-1]]",
            "[split('a/b', '/')[+1]]",
            "[split('a/b', '/')[0]junk]",
            "[concat('x',)]",
            "[parameters('bad')]",
            "[variables('a')]",
            "[format('{1}', 'x')]",
            "[format('{', 'x')]",
            "[concat('x','y')]junk",
            "[resourceId('t/x','a')]",
            "[concat('a','b')foo]",
            "[concat('a', 'b)]",
        ] {
            assert!(resolve(s, &Strings::new(), &vars).is_err(), "{s}");
        }
        let bomb = format!("[format('{}', '{}')]", "{0}".repeat(100), "x".repeat(100));
        assert!(resolve(&bomb, &Strings::new(), &vars).is_err());
        let wide = format!("[concat({})]", vec!["''"; 200].join(","));
        assert!(resolve(&wide, &Strings::new(), &vars).is_err());
    }
}
