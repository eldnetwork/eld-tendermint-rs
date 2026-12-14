//! Namespace slug rules used by registration and post-message txs.
//!
//! CADO path helpers and [`NamespaceRecord`] stay in `eld-common` (they need CADO).

use crate::error::EldError;

const SLUG_MIN_LEN: usize = 3;
const SLUG_MAX_LEN: usize = 32;

/// Normalizes user input to a canonical slug (trim + lowercase), then validates format.
pub fn normalize_namespace_slug(input: &str) -> Result<String, EldError> {
    let slug = input.trim().to_ascii_lowercase();
    validate_namespace_slug(&slug)?;
    Ok(slug)
}

/// Validates canonical slug format (does not check reserved names).
pub fn validate_namespace_slug(slug: &str) -> Result<(), EldError> {
    if slug.len() < SLUG_MIN_LEN || slug.len() > SLUG_MAX_LEN {
        return Err(EldError::ValidationError {
            field: "namespace_slug".to_string(),
            value: slug.to_string(),
            details: format!(
                "Namespace slug length must be between {SLUG_MIN_LEN} and {SLUG_MAX_LEN} characters"
            ),
        });
    }

    if slug.starts_with('-') || slug.ends_with('-') {
        return Err(EldError::ValidationError {
            field: "namespace_slug".to_string(),
            value: slug.to_string(),
            details: "Namespace slug must not start or end with '-'".to_string(),
        });
    }

    if slug.contains("--") {
        return Err(EldError::ValidationError {
            field: "namespace_slug".to_string(),
            value: slug.to_string(),
            details: "Namespace slug must not contain consecutive '-'".to_string(),
        });
    }

    if !slug
        .chars()
        .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-')
    {
        return Err(EldError::ValidationError {
            field: "namespace_slug".to_string(),
            value: slug.to_string(),
            details: "Namespace slug may only contain lowercase letters, digits, and '-'"
                .to_string(),
        });
    }

    Ok(())
}

/// Validates content-upload namespace format: ASCII lowercase letters `a`–`z` only, length 3–32.
///
/// Stricter than [`validate_namespace_slug`] (no digits or hyphens). Input must already be
/// trimmed and lowercased (see [`normalize_content_upload_namespace`]).
pub fn validate_content_upload_namespace_slug(slug: &str) -> Result<(), EldError> {
    if slug.len() < SLUG_MIN_LEN || slug.len() > SLUG_MAX_LEN {
        return Err(EldError::ValidationError {
            field: "namespace".to_string(),
            value: slug.to_string(),
            details: format!(
                "Namespace length must be between {SLUG_MIN_LEN} and {SLUG_MAX_LEN} characters"
            ),
        });
    }

    if !slug.chars().all(|c| c.is_ascii_lowercase()) {
        return Err(EldError::ValidationError {
            field: "namespace".to_string(),
            value: slug.to_string(),
            details: "Namespace may only contain lowercase letters a-z".to_string(),
        });
    }

    Ok(())
}

/// Normalizes content-upload namespace input: trim + ASCII lowercase only (no format validation).
pub fn normalize_content_upload_namespace(input: &str) -> String {
    input.trim().to_ascii_lowercase()
}

/// Resolves optional upload namespace: `None` or empty/whitespace → `None`, else canonical slug.
pub fn resolve_optional_namespace(input: Option<String>) -> Result<Option<String>, EldError> {
    match input {
        None => Ok(None),
        Some(s) if s.trim().is_empty() => Ok(None),
        Some(s) => {
            let normalized = normalize_content_upload_namespace(&s);
            validate_content_upload_namespace_slug(&normalized)?;
            Ok(Some(normalized))
        }
    }
}

/// Returns true if `namespace_slug` is reserved and cannot be registered.
pub fn is_reserved_namespace_slug(namespace_slug: &str) -> bool {
    RESERVED_NAMESPACE_SLUGS.contains(&namespace_slug)
}

/// Scope names without `@`, plus fixed reserved slugs.
const RESERVED_NAMESPACE_SLUGS: &[&str] = &[
    "eld",
    "user",
    "public",
    "contract",
    "test",
    "other",
    "pinboard",
    "admin",
    "namespace",
];

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn normalize_namespace_slug_lowercases_and_trims() {
        assert_eq!(normalize_namespace_slug("  Peter  ").unwrap(), "peter");
    }

    #[test]
    fn validate_namespace_slug_accepts_valid() {
        assert!(validate_namespace_slug("peter").is_ok());
        assert!(validate_namespace_slug("a-b-c").is_ok());
        assert!(validate_namespace_slug("abc").is_ok());
        assert!(validate_namespace_slug(&"a".repeat(32)).is_ok());
    }

    #[test]
    fn validate_namespace_slug_rejects_bad() {
        assert!(validate_namespace_slug("ab").is_err());
        assert!(validate_namespace_slug(&"a".repeat(33)).is_err());
        assert!(validate_namespace_slug("-abc").is_err());
        assert!(validate_namespace_slug("abc-").is_err());
        assert!(validate_namespace_slug("a--b").is_err());
        assert!(validate_namespace_slug("Peter").is_err());
        assert!(validate_namespace_slug("a_b").is_err());
    }

    #[test]
    fn resolve_optional_namespace_empty_skips() {
        assert_eq!(resolve_optional_namespace(None).unwrap(), None);
        assert_eq!(
            resolve_optional_namespace(Some("  ".to_string())).unwrap(),
            None
        );
        assert_eq!(
            resolve_optional_namespace(Some("Peter".to_string())).unwrap(),
            Some("peter".to_string())
        );
        assert!(resolve_optional_namespace(Some("a-b".to_string())).is_err());
    }

    #[test]
    fn reserved_slugs() {
        assert!(is_reserved_namespace_slug("eld"));
        assert!(is_reserved_namespace_slug("pinboard"));
        assert!(!is_reserved_namespace_slug("peter"));
    }
}
