//! Which database the gateway uses, resolved in exactly one place.
//!
//! The durable stores — billing rate locks, the activation guard, managed API keys, onboarding
//! tenants, the audit sink — were all selected by `MOR_WEBHOOK_DATABASE_URL`, a variable named for
//! one merchant-of-record webhook. That meant the obvious `DATABASE_URL` did nothing, and an
//! operator who set it correctly still got an in-memory gateway with no way to tell why.
//!
//! `DATABASE_URL` is now the primary name. `MOR_WEBHOOK_DATABASE_URL` keeps working as a legacy
//! fallback so no existing deployment breaks, and using it logs a warning so the rename is visible
//! rather than silent.

/// The name an operator should use.
pub const PRIMARY: &str = "DATABASE_URL";
/// The name that used to select the durable backend. Still honoured, never required.
pub const LEGACY: &str = "MOR_WEBHOOK_DATABASE_URL";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Source {
    Primary,
    Legacy,
}

/// Resolve the connection string from a lookup, so the precedence is testable without touching
/// process-global environment variables.
pub fn resolve<F>(lookup: F) -> Option<(String, Source)>
where
    F: Fn(&str) -> Option<String>,
{
    fn clean(value: Option<String>) -> Option<String> {
        value
            .map(|v| v.trim().to_string())
            .filter(|v| !v.is_empty())
    }
    if let Some(url) = clean(lookup(PRIMARY)) {
        return Some((url, Source::Primary));
    }
    clean(lookup(LEGACY)).map(|url| (url, Source::Legacy))
}

/// The configured connection string, or `None` for the in-memory backend.
pub fn database_url() -> Option<String> {
    let resolved = resolve(|key| std::env::var(key).ok());
    if matches!(resolved, Some((_, Source::Legacy))) {
        tracing::warn!(
            "{} is set but {} is not; the legacy name still works and should be renamed",
            LEGACY,
            PRIMARY
        );
    }
    resolved.map(|(url, _)| url)
}

/// True when a durable backend is configured.
pub fn configured() -> bool {
    database_url().is_some()
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashMap;

    fn lookup(pairs: &[(&str, &str)]) -> impl Fn(&str) -> Option<String> {
        let map: HashMap<String, String> = pairs
            .iter()
            .map(|(k, v)| ((*k).to_string(), (*v).to_string()))
            .collect();
        move |key: &str| map.get(key).cloned()
    }

    #[test]
    fn primary_wins_when_both_are_set() {
        let resolved = resolve(lookup(&[
            (PRIMARY, "postgres://primary"),
            (LEGACY, "postgres://legacy"),
        ]));
        assert_eq!(
            resolved,
            Some(("postgres://primary".to_string(), Source::Primary))
        );
    }

    #[test]
    fn the_legacy_name_still_works() {
        let resolved = resolve(lookup(&[(LEGACY, "postgres://legacy")]));
        assert_eq!(
            resolved,
            Some(("postgres://legacy".to_string(), Source::Legacy))
        );
    }

    #[test]
    fn neither_set_means_the_in_memory_backend() {
        assert_eq!(resolve(lookup(&[])), None);
    }

    #[test]
    fn blank_values_are_not_a_configuration() {
        assert_eq!(resolve(lookup(&[(PRIMARY, "   ")])), None);
        assert_eq!(resolve(lookup(&[(PRIMARY, ""), (LEGACY, " ")])), None);
    }

    #[test]
    fn surrounding_whitespace_is_trimmed() {
        let resolved = resolve(lookup(&[(PRIMARY, "  postgres://x\n")]));
        assert_eq!(
            resolved,
            Some(("postgres://x".to_string(), Source::Primary))
        );
    }
}
