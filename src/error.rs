//! The errors a conversion can fail with.

use std::fmt;

/// Why a CEL expression could not be converted to SQL.
///
/// Each variant but [`Error::Parse`] and [`Error::InvalidSchema`] is one of
/// the error kinds of the cel2sql conformance suite; [`Error::kind`] gives
/// its name there. The message says what was wrong, and may quote the
/// expression: log it, but do not show it to an end user as it stands.
#[derive(Clone, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub enum Error {
    /// The expression is not valid CEL syntax.
    Parse(String),
    /// Valid CEL that cel2sql does not translate.
    UnsupportedExpression(String),
    /// cel2sql translates it, but not for the selected dialect.
    UnsupportedDialectFeature(String),
    /// An identifier is not a plain name, or is a reserved word.
    InvalidFieldName(String),
    /// A function was called with arguments cel2sql does not accept.
    InvalidArguments(String),
    /// A regular expression is malformed or refused as unsafe.
    InvalidRegex(String),
    /// A duration literal cannot be parsed or represented.
    InvalidDuration(String),
    /// A nesting-depth or output-length limit was passed.
    LimitExceeded(String),
    /// A field is not in the schema, with schema validation on.
    InvalidSchema(String),
}

impl Error {
    /// The name of this error's kind: for every variant but `Parse`
    /// (`"parse-error"`) and `InvalidSchema` (`"invalid-schema"`), the kind
    /// of the conformance suite's SPEC.md, "Errors".
    pub fn kind(&self) -> &'static str {
        match self {
            Error::Parse(_) => "parse-error",
            Error::UnsupportedExpression(_) => "unsupported-expression",
            Error::UnsupportedDialectFeature(_) => "unsupported-dialect-feature",
            Error::InvalidFieldName(_) => "invalid-field-name",
            Error::InvalidArguments(_) => "invalid-arguments",
            Error::InvalidRegex(_) => "invalid-regex",
            Error::InvalidDuration(_) => "invalid-duration",
            Error::LimitExceeded(_) => "limit-exceeded",
            Error::InvalidSchema(_) => "invalid-schema",
        }
    }

    /// The message, without the kind.
    pub fn message(&self) -> &str {
        match self {
            Error::Parse(m)
            | Error::UnsupportedExpression(m)
            | Error::UnsupportedDialectFeature(m)
            | Error::InvalidFieldName(m)
            | Error::InvalidArguments(m)
            | Error::InvalidRegex(m)
            | Error::InvalidDuration(m)
            | Error::LimitExceeded(m)
            | Error::InvalidSchema(m) => m,
        }
    }
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}: {}", self.kind(), self.message())
    }
}

impl std::error::Error for Error {}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn kinds_are_the_suite_names() {
        assert_eq!(
            Error::UnsupportedDialectFeature(String::new()).kind(),
            "unsupported-dialect-feature"
        );
        assert_eq!(Error::LimitExceeded(String::new()).kind(), "limit-exceeded");
        assert_eq!(
            Error::InvalidArguments("x".into()).to_string(),
            "invalid-arguments: x"
        );
    }
}
