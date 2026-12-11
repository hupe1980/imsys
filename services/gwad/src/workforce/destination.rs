//! Restore only recognized desk routes and bounded fields after a browser round trip.
use crate::store::{
    Kind,
    queue::{DISPATCH_STATES, STATES},
};
use std::collections::BTreeSet;
use url::form_urlencoded::{self, Serializer};

fn positive(s: &str) -> bool {
    !s.starts_with('0')
        && s.bytes().all(|b| b.is_ascii_digit())
        && s.parse::<i64>().is_ok_and(|n| n > 0)
}
fn recipient(s: &str) -> bool {
    !s.bytes().any(|c| c.is_ascii_uppercase()) && smgw_wan::parse_recipient(s).is_ok()
}

pub(super) fn parse(value: &str) -> Option<String> {
    parse_route(value.strip_prefix('#')?, 0).map(|s| format!("#{s}"))
}

fn parse_route(value: &str, depth: usize) -> Option<String> {
    if value.len() > 1024 || value.contains('#') || value.chars().any(char::is_control) {
        return None;
    }
    let (path, query) = value.split_once('?').unwrap_or((value, ""));
    let parts = path.split('/').collect::<Vec<_>>();
    let directory = match parts.as_slice() {
        ["orders"] => false,
        ["order", id] if positive(id) => false,
        ["order", id, "dispatches", number]
            if positive(id) && positive(number) && number.parse::<i32>().is_ok() =>
        {
            false
        }
        ["routes"] => true,
        ["gateway", id] if recipient(id) => true,
        _ => return None,
    };
    let mut seen = BTreeSet::new();
    let mut fields = Serializer::new(String::new());
    for (key, value) in form_urlencoded::parse(query.as_bytes()) {
        if !seen.insert(key.to_string()) {
            return None;
        }
        let valid = match key.as_ref() {
            "from" if !directory && depth == 0 => {
                parse_route(&value, depth + 1).is_some() && value.starts_with("gateway/")
            }
            "before" | "receipts_before" => positive(&value),
            "after" if directory => value
                .split_once('.')
                .is_some_and(|(id, revision)| recipient(id) && positive(revision)),
            "after" => positive(&value),
            "status" if directory => matches!(value.as_ref(), "active" | "retired"),
            // Control characters were refused in the raw link; decoding may reveal others.
            "search" | "firmware" if directory => {
                value.len() <= 256 && !value.chars().any(char::is_control)
            }
            "health" if directory => {
                matches!(value.as_ref(), "alarm" | "clock" | "silent" | "certificate")
            }
            "kind" if !directory => Kind::parse(&value).is_some(),
            "recipient" if !directory => recipient(&value),
            "pin" if !directory => {
                value.len() == 64 && value.bytes().all(|b| b.is_ascii_hexdigit())
            }
            "state" if !directory => STATES.contains(&value.as_ref()),
            "dispatch_state" if !directory => DISPATCH_STATES.contains(&value.as_ref()),
            _ => false,
        };
        if !valid {
            return None;
        }
        fields.append_pair(&key, &value);
    }
    if (!directory && seen.contains("before") && seen.contains("after"))
        || (seen.contains("pin") && !seen.contains("recipient"))
    {
        return None;
    }
    let filters = fields.finish();
    if path.len() + filters.len() + 1 > 1024 {
        return None;
    }
    Some(if filters.is_empty() {
        path.to_owned()
    } else {
        format!("{path}?{filters}")
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn restores_recognized_bookmarks() {
        // Every filter the desk offers; its own tests check that the list is complete.
        let links: Vec<String> =
            serde_json::from_str(include_str!("../../../../web/desk/links.json")).unwrap();
        for path in &links {
            assert_eq!(parse(path).as_ref(), Some(path));
        }
        for path in [
            "https://example.org",
            "#//example.org",
            "#orders?state=pending&state=other",
            "#order/0",
            "#order/1/dispatches/-1",
            "#orders?after=4%0D%0A",
            "#queue",
            "#job/1",
            "#routes?return=https://example.org",
            "#orders?from=//external",
            "#orders?kind=readout",
            "#orders?health=alarm",
            "#routes?health=other",
            "#routes?kind=state",
            "#routes?firmware=1.4%0D%0ALocation:+x",
        ] {
            assert!(parse(path).is_none());
        }
    }
}
