//! Navegação tolerante em JSON do InnerTube (equivalente ao `nav()` do ytmusicapi).

use serde_json::Value;

/// Segue um caminho de chaves; segmentos numéricos indexam arrays.
pub fn nav<'a>(v: &'a Value, path: &[&str]) -> Option<&'a Value> {
    let mut cur = v;
    for seg in path {
        cur = match cur {
            Value::Object(m) => m.get(*seg)?,
            Value::Array(a) => a.get(seg.parse::<usize>().ok()?)?,
            _ => return None,
        };
    }
    Some(cur)
}

pub fn nav_str<'a>(v: &'a Value, path: &[&str]) -> Option<&'a str> {
    nav(v, path)?.as_str()
}

pub fn nav_arr<'a>(v: &'a Value, path: &[&str]) -> &'a [Value] {
    nav(v, path).and_then(Value::as_array).map(Vec::as_slice).unwrap_or(&[])
}

/// Texto de um objeto `{runs:[{text}]}` ou `{simpleText}`.
pub fn text_of(v: &Value) -> Option<String> {
    if let Some(runs) = v.get("runs").and_then(Value::as_array) {
        let s: String = runs.iter().filter_map(|r| r.get("text").and_then(Value::as_str)).collect();
        return (!s.is_empty()).then_some(s);
    }
    v.get("simpleText").and_then(Value::as_str).map(str::to_owned)
}

/// Primeira (normalmente única) chave de um objeto renderer.
pub fn first_entry(v: &Value) -> Option<(&str, &Value)> {
    v.as_object()?.iter().next().map(|(k, v)| (k.as_str(), v))
}

/// `pageType` de um `navigationEndpoint.browseEndpoint`.
pub fn page_type(endpoint_owner: &Value) -> Option<&str> {
    nav_str(
        endpoint_owner,
        &[
            "navigationEndpoint",
            "browseEndpoint",
            "browseEndpointContextSupportedConfigs",
            "browseEndpointContextMusicConfig",
            "pageType",
        ],
    )
}

/// Escolhe a menor miniatura com largura >= 200px (ou a maior disponível).
pub fn best_thumbnail(thumbs: &[Value]) -> Option<String> {
    let mut best: Option<(u64, &str)> = None;
    let mut largest: Option<(u64, &str)> = None;
    for t in thumbs {
        let Some(url) = t.get("url").and_then(Value::as_str) else { continue };
        let w = t.get("width").and_then(Value::as_u64).unwrap_or(0);
        if largest.is_none_or(|(lw, _)| w > lw) {
            largest = Some((w, url));
        }
        if w >= 200 && best.is_none_or(|(bw, _)| w < bw) {
            best = Some((w, url));
        }
    }
    best.or(largest).map(|(_, u)| {
        if u.starts_with("//") {
            format!("https:{u}")
        } else {
            u.to_owned()
        }
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn navigates() {
        let v = json!({"a": {"b": [ {"c": "x"} ]}});
        assert_eq!(nav_str(&v, &["a", "b", "0", "c"]), Some("x"));
        assert!(nav(&v, &["a", "b", "1"]).is_none());
        assert_eq!(text_of(&json!({"runs":[{"text":"a"},{"text":"b"}]})), Some("ab".into()));
    }

    #[test]
    fn picks_thumbnail() {
        let t = json!([{"url":"s","width":60},{"url":"m","width":226},{"url":"l","width":544}]);
        assert_eq!(best_thumbnail(t.as_array().unwrap()).as_deref(), Some("m"));
    }
}
