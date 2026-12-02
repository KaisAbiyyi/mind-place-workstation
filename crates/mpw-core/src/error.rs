//! Error types and stable machine-readable error codes for MPW core.

use thiserror::Error;

/// Core error type returned across `mpw-core` boundaries and ports.
#[derive(Debug, Error, Clone, PartialEq, Eq)]
pub enum MpwError {
    /// Caller supplied invalid input or failed validation.
    #[error("invalid input: {0}")]
    InvalidInput(String),

    /// Feature belongs to a downstream work package not yet implemented.
    #[error("not implemented: {0}")]
    NotImplemented(String),

    /// Adapter or payload violated an architectural or format contract.
    #[error("contract violation: {0}")]
    ContractViolation(String),

    /// Required adapter or local runtime dependency is currently unavailable.
    #[error("unavailable: {0}")]
    Unavailable(String),

    /// A task cannot be claimed now: not ready, already held, or waiting on prerequisites.
    #[error("not claimable: {0}")]
    NotClaimable(String),

    /// A report named a dispatch that is not the task's current one (fencing).
    #[error("stale dispatch: {0}")]
    StaleDispatch(String),

    /// The task status machine does not allow this change.
    #[error("illegal transition: {0}")]
    IllegalTransition(String),
    /// A managed dispatch still has unmet acceptance checks.
    #[error("acceptance pending: {0}")]
    AcceptancePending(String),
}

impl MpwError {
    /// Returns a stable uppercase error code suitable for JSON responses and logs.
    pub const fn code(&self) -> &'static str {
        match self {
            Self::InvalidInput(_) => "MPW_INVALID_INPUT",
            Self::NotImplemented(_) => "MPW_NOT_IMPLEMENTED",
            Self::ContractViolation(_) => "MPW_CONTRACT_VIOLATION",
            Self::Unavailable(_) => "MPW_UNAVAILABLE",
            Self::NotClaimable(_) => "MPW_NOT_CLAIMABLE",
            Self::StaleDispatch(_) => "MPW_STALE_DISPATCH",
            Self::IllegalTransition(_) => "MPW_ILLEGAL_TRANSITION",
            Self::AcceptancePending(_) => "MPW_ACCEPTANCE_PENDING",
        }
    }
}

/// Convenience result alias using [`MpwError`].
pub type Result<T> = std::result::Result<T, MpwError>;

#[cfg(test)]
mod tests {
    use super::MpwError;

    #[test]
    fn error_codes_are_stable() {
        assert_eq!(
            MpwError::InvalidInput("x".into()).code(),
            "MPW_INVALID_INPUT"
        );
        assert_eq!(
            MpwError::NotImplemented("x".into()).code(),
            "MPW_NOT_IMPLEMENTED"
        );
        assert_eq!(
            MpwError::ContractViolation("x".into()).code(),
            "MPW_CONTRACT_VIOLATION"
        );
        assert_eq!(MpwError::Unavailable("x".into()).code(), "MPW_UNAVAILABLE");
        assert_eq!(
            MpwError::NotClaimable("x".into()).code(),
            "MPW_NOT_CLAIMABLE"
        );
        assert_eq!(
            MpwError::StaleDispatch("x".into()).code(),
            "MPW_STALE_DISPATCH"
        );
        assert_eq!(
            MpwError::IllegalTransition("x".into()).code(),
            "MPW_ILLEGAL_TRANSITION"
        );
    }
}
