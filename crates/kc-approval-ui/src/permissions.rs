//! What the signed-in user may do, read from the `permissions` of the coordinator's session object. A small mirror of
//! kubeclaw-core's matcher (`crates/policy/src/{permission,resource}.rs`) for `admin:` resources only:
//!
//! - a grant covers a resource when the kinds (the part before the first `:`) are equal and the grant's name is `*` or
//!   equals the resource's name; `*` never crosses the kind prefix;
//! - the verb must be the one asked for, or `admin` when `read` is asked (`admin` implies `read`, never `invoke`).
//!
//! The ui never asks about a non-`admin:` resource: those rules (the `capability:` hierarchy) are not mirrored. A list of
//! grants that is absent from the session object is `None` at the call site, and the ui then asks the coordinator instead.

use serde_json::Value;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Grant {
    pub resource: String,
    pub verb: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Verb {
    Read,
    Admin,
}

/// The grants of a session object's `permissions` member. `None` when it is absent or not a list of
/// `{resource, verb}` strings (a malformed entry makes the whole list untrusted, so the caller asks the coordinator).
pub fn parse(v: Option<&Value>) -> Option<Vec<Grant>> {
    v?.as_array()?
        .iter()
        .map(|g| {
            Some(Grant {
                resource: g.get("resource")?.as_str()?.to_string(),
                verb: g.get("verb")?.as_str()?.to_string(),
            })
        })
        .collect()
}

fn split(s: &str) -> (&str, &str) {
    s.split_once(':').unwrap_or((s, ""))
}

fn pattern_matches(pattern: &str, resource: &str) -> bool {
    let (pk, pn) = split(pattern);
    let (rk, rn) = split(resource);
    pk == rk && (pn == "*" || pn == rn)
}

fn verb_covers(held: &str, wanted: Verb) -> bool {
    match wanted {
        Verb::Read => held == "read" || held == "admin",
        Verb::Admin => held == "admin",
    }
}

/// Does the list allow `verb` on the `admin:` resource? Any other resource is never allowed here.
pub fn allows(grants: &[Grant], verb: Verb, resource: &str) -> bool {
    resource.starts_with("admin:")
        && grants
            .iter()
            .any(|g| verb_covers(&g.verb, verb) && pattern_matches(&g.resource, resource))
}

/// Does the list hold any grant on an `admin:` resource (core's `is_operator`)?
pub fn is_operator(grants: &[Grant]) -> bool {
    grants.iter().any(|g| g.resource.starts_with("admin:"))
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn g(resource: &str, verb: &str) -> Grant {
        Grant {
            resource: resource.into(),
            verb: verb.into(),
        }
    }

    #[test]
    fn exact_and_wildcard() {
        assert!(allows(
            &[g("admin:tools", "read")],
            Verb::Read,
            "admin:tools"
        ));
        assert!(allows(&[g("admin:*", "admin")], Verb::Read, "admin:tools"));
        assert!(allows(&[g("admin:*", "admin")], Verb::Admin, "admin:tools"));
        assert!(allows(&[g("admin:*", "read")], Verb::Read, "admin:tools"));
        assert!(!allows(
            &[g("admin:users", "admin")],
            Verb::Read,
            "admin:tools"
        ));
        assert!(!allows(&[], Verb::Read, "admin:tools"));
    }

    #[test]
    fn admin_implies_read_never_the_reverse_or_invoke() {
        assert!(allows(
            &[g("admin:tools", "admin")],
            Verb::Read,
            "admin:tools"
        ));
        assert!(!allows(
            &[g("admin:tools", "read")],
            Verb::Admin,
            "admin:tools"
        ));
        assert!(!allows(
            &[g("admin:tools", "invoke")],
            Verb::Read,
            "admin:tools"
        ));
        assert!(!allows(
            &[g("admin:*", "invoke")],
            Verb::Read,
            "admin:tools"
        ));
    }

    #[test]
    fn a_wildcard_never_crosses_kinds_or_shared_prefixes() {
        assert!(!allows(&[g("tool:*", "admin")], Verb::Read, "admin:tools"));
        assert!(!allows(
            &[g("admin_x:*", "admin")],
            Verb::Read,
            "admin:tools"
        ));
        assert!(!allows(
            &[g("admin:tool", "admin")],
            Verb::Read,
            "admin:tools"
        ));
        assert!(!allows(
            &[g("admin:tools2", "admin")],
            Verb::Read,
            "admin:tools"
        ));
        assert!(!allows(&[g("*", "admin")], Verb::Read, "admin:tools"));
        assert!(!allows(&[g("admin:*", "admin")], Verb::Read, "tool:x"));
    }

    #[test]
    fn admin_tasks_and_agent_runs_grants() {
        // (grants, can read admin:tasks, can read admin:agent_runs)
        let table: Vec<(Vec<Grant>, bool, bool)> = vec![
            (vec![g("admin:*", "read")], true, true),
            (vec![g("admin:*", "admin")], true, true),
            (vec![g("admin:tasks", "read")], true, false),
            (vec![g("admin:tasks", "admin")], true, false),
            (vec![g("admin:agent_runs", "read")], false, true),
            (vec![g("admin:agent_runs", "admin")], false, true),
            (vec![g("admin:tasks", "invoke")], false, false),
            (vec![g("admin:tools", "admin")], false, false),
            (
                vec![g("admin:task", "read"), g("admin:agent_run", "read")],
                false,
                false,
            ),
            (vec![g("admin:tasks2", "read")], false, false),
            (vec![g("tool:*", "admin")], false, false),
            (vec![], false, false),
        ];
        for (grants, tasks, runs) in table {
            assert_eq!(
                allows(&grants, Verb::Read, "admin:tasks"),
                tasks,
                "{grants:?}"
            );
            assert_eq!(
                allows(&grants, Verb::Read, "admin:agent_runs"),
                runs,
                "{grants:?}"
            );
        }
    }

    #[test]
    fn operator_is_any_admin_resource() {
        assert!(is_operator(&[g("admin:users", "read")]));
        assert!(!is_operator(&[g("tool:echo", "invoke")]));
        assert!(!is_operator(&[]));
    }

    #[test]
    fn parse_is_all_or_nothing() {
        let ok = json!([{"resource": "admin:tools", "verb": "read"}]);
        assert_eq!(parse(Some(&ok)), Some(vec![g("admin:tools", "read")]));
        assert_eq!(parse(Some(&json!([]))), Some(vec![]));
        assert_eq!(parse(None), None);
        assert_eq!(parse(Some(&json!("x"))), None);
        assert_eq!(parse(Some(&json!([{"resource": "admin:tools"}]))), None);
        assert_eq!(
            parse(Some(
                &json!([{"resource": "admin:tools", "verb": "read"}, 3])
            )),
            None
        );
    }
}
