use miette::Diagnostic;
use rattler::install::InstallerError;
use rattler_cache::package_cache::{PackageCacheError, PackageCacheLayerError};
use rattler_package_streaming::ExtractError;
use reqwest::StatusCode;
use thiserror::Error;

pub struct FailedFetch {
    filename: String,
    cause: PackageCacheError,
}

/// Which way the channel disagreed with what pixi expected for a package.
pub enum ChannelFetchFailure {
    Changed(FailedFetch),
    Missing(FailedFetch),
}

impl ChannelFetchFailure {
    /// Classifies an installer error, or gives it back when it is not caused
    /// by the channel content.
    pub fn classify(err: InstallerError) -> Result<Self, InstallerError> {
        let InstallerError::FailedToFetch(filename, cause) = err else {
            return Err(err);
        };
        match failure_constructor(&cause) {
            Some(construct) => Ok(construct(FailedFetch { filename, cause })),
            None => Err(InstallerError::FailedToFetch(filename, cause)),
        }
    }
}

/// A package recorded in a lock file could not be fetched because the channel
/// serves something else.
#[derive(Debug, Error, Diagnostic)]
pub enum LockedChannelPackageError {
    #[error("{filename} on the channel is not the same file that pixi.lock expects")]
    #[diagnostic(help(
        "the package was probably rebuilt and republished under the same name. Run `pixi update <package>` to record the new version, then commit pixi.lock"
    ))]
    ChangedOnChannel {
        filename: String,
        #[source]
        cause: PackageCacheError,
    },

    #[error("{filename} is no longer available on the channel")]
    #[diagnostic(help(
        "the package may have been removed or replaced by a newer build. Run `pixi update <package>` to choose a version that exists, then commit pixi.lock"
    ))]
    MissingFromChannel {
        filename: String,
        #[source]
        cause: PackageCacheError,
    },
}

/// A package chosen from cached repodata could not be fetched because the
/// channel serves something else.
#[derive(Debug, Error, Diagnostic)]
pub enum UnlockedChannelPackageError {
    #[error("{filename} on the channel does not match the channel's package index")]
    #[diagnostic(help(
        "the package was probably republished while pixi had an older copy of the index. Run `pixi clean cache --repodata` and try again"
    ))]
    ChangedOnChannel {
        filename: String,
        #[source]
        cause: PackageCacheError,
    },

    #[error("{filename} is no longer available on the channel")]
    #[diagnostic(help(
        "pixi's copy of the channel's package index may be out of date. Run `pixi clean cache --repodata` and try again"
    ))]
    MissingFromChannel {
        filename: String,
        #[source]
        cause: PackageCacheError,
    },
}

impl From<ChannelFetchFailure> for LockedChannelPackageError {
    fn from(failure: ChannelFetchFailure) -> Self {
        match failure {
            ChannelFetchFailure::Changed(FailedFetch { filename, cause }) => {
                Self::ChangedOnChannel { filename, cause }
            }
            ChannelFetchFailure::Missing(FailedFetch { filename, cause }) => {
                Self::MissingFromChannel { filename, cause }
            }
        }
    }
}

impl From<ChannelFetchFailure> for UnlockedChannelPackageError {
    fn from(failure: ChannelFetchFailure) -> Self {
        match failure {
            ChannelFetchFailure::Changed(FailedFetch { filename, cause }) => {
                Self::ChangedOnChannel { filename, cause }
            }
            ChannelFetchFailure::Missing(FailedFetch { filename, cause }) => {
                Self::MissingFromChannel { filename, cause }
            }
        }
    }
}

fn failure_constructor(
    cause: &PackageCacheError,
) -> Option<fn(FailedFetch) -> ChannelFetchFailure> {
    match extract_error(cause)? {
        ExtractError::HashMismatch { .. } => Some(ChannelFetchFailure::Changed),
        ExtractError::ReqwestError(err) if is_not_found(err) => Some(ChannelFetchFailure::Missing),
        _ => None,
    }
}

fn extract_error(cause: &PackageCacheError) -> Option<&ExtractError> {
    let PackageCacheError::LayerError(layer) = cause else {
        return None;
    };
    let PackageCacheLayerError::FetchError(fetch) =
        layer.downcast_ref::<PackageCacheLayerError>()?
    else {
        return None;
    };
    fetch.downcast_ref()
}

fn is_not_found(err: &reqwest_middleware::Error) -> bool {
    matches!(
        err,
        reqwest_middleware::Error::Reqwest(err) if err.status() == Some(StatusCode::NOT_FOUND)
    )
}
