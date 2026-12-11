//! Walking YouTube's deeply nested renderer JSON. Ported from the Android app's Json.kt (from Prism, GPL-3.0-or-later).
use serde_json::Value;

pub trait J {
    /// The value at a JSON pointer ("/a/0/b").
    fn at(&self, path: &str) -> Option<&Value>;
    fn s(&self, path: &str) -> Option<&str>;
    /// A number that YouTube sends either as a number or as a string.
    fn num(&self, path: &str) -> Option<u64>;
    fn arr(&self, path: &str) -> &[Value];
    /// Concatenated text of a `{ runs: [...] }` or `{ simpleText }` node at `path`.
    fn text(&self, path: &str) -> Option<String>;
    fn runs(&self, path: &str) -> &[Value];
    /// Depth-first search for the first value stored under `key`.
    fn find(&self, key: &str) -> Option<&Value>;
    /// Every object stored under `key`; matches are not searched inside.
    fn find_all(&self, key: &str) -> Vec<&Value>;
    /// The largest thumbnail URL in a `thumbnails` list found anywhere under this node.
    fn thumb(&self) -> Option<String>;
}

impl J for Value {
    fn at(&self, path: &str) -> Option<&Value> {
        self.pointer(path)
    }
    fn s(&self, path: &str) -> Option<&str> {
        self.pointer(path)?.as_str()
    }
    fn num(&self, path: &str) -> Option<u64> {
        let v = self.pointer(path)?;
        v.as_u64().or_else(|| v.as_str()?.parse().ok())
    }
    fn arr(&self, path: &str) -> &[Value] {
        self.pointer(path).and_then(Value::as_array).map_or(&[], Vec::as_slice)
    }
    fn text(&self, path: &str) -> Option<String> {
        let node = self.pointer(path)?;
        if let Some(t) = node.s("/simpleText") {
            return Some(t.to_string());
        }
        let runs = node.get("runs")?.as_array()?;
        Some(runs.iter().filter_map(|r| r.s("/text")).collect())
    }
    fn runs(&self, path: &str) -> &[Value] {
        self.pointer(path).and_then(|n| n.get("runs")).and_then(Value::as_array).map_or(&[], Vec::as_slice)
    }
    fn find(&self, key: &str) -> Option<&Value> {
        match self {
            Value::Object(o) => o.get(key).or_else(|| o.values().find_map(|v| v.find(key))),
            Value::Array(a) => a.iter().find_map(|v| v.find(key)),
            _ => None,
        }
    }
    fn find_all(&self, key: &str) -> Vec<&Value> {
        fn walk<'a>(v: &'a Value, key: &str, out: &mut Vec<&'a Value>) {
            match v {
                Value::Object(o) => {
                    for (k, v) in o {
                        if k == key && v.is_object() {
                            out.push(v)
                        } else {
                            walk(v, key, out)
                        }
                    }
                }
                Value::Array(a) => a.iter().for_each(|v| walk(v, key, out)),
                _ => {}
            }
        }
        let mut out = Vec::new();
        walk(self, key, &mut out);
        out
    }
    fn thumb(&self) -> Option<String> {
        self.find("thumbnails")?.as_array()?.last()?.s("/url").map(str::to_string)
    }
}
