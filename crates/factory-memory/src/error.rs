use factory_domain::MemoryLayer;
use thiserror::Error;

#[derive(Debug, Error)]
pub enum MemoryError {
    #[error("I/O error: {0}")]
    Io(#[from] std::io::Error),

    #[error("YAML parse error in `{path}`: {message}")]
    Yaml { path: String, message: String },

    #[error("invalid topology `{project}`: {reason}")]
    InvalidTopology { project: String, reason: String },

    #[error("memory root `{0}` must be a real directory (not a symlink or file)")]
    InvalidMemoryRoot(String),

    #[error("unsafe or out-of-scope memory path `{path}`: {reason}")]
    UnsafePath { path: String, reason: String },

    #[error("refusing to traverse or modify symlink at `{0}`")]
    SymlinkNotAllowed(String),

    #[error("memory file `{path}` exceeds maximum allowed size ({size} > {max} bytes)")]
    FileTooLarge { path: String, size: u64, max: u64 },

    #[error("memory file `{path}` already exists; pass overwrite=true to update it")]
    AlreadyExists { path: String },

    #[error("cannot promote proposal `{proposal_id}` to layer `{layer:?}`: {reason}")]
    InvalidPromotion {
        proposal_id: String,
        layer: MemoryLayer,
        reason: String,
    },

    #[error(
        "ambiguous legacy repository memory directory `repos/{slug}/` shared by multiple projects ({projects:?}); migrate to `repos/<project_slug>/{slug}/`"
    )]
    AmbiguousLegacyRepoScope { slug: String, projects: Vec<String> },

    #[error(
        "unowned legacy repository memory directory `repos/{slug}/` matches zero registered repositories; migrate to `repos/<project_slug>/{slug}/` or register the repository"
    )]
    UnownedLegacyRepoScope { slug: String },

    #[error(
        "unowned project-qualified repository memory directory `repos/{project_slug}/{repo_slug}/` matches zero registered repositories"
    )]
    UnownedQualifiedRepoScope {
        project_slug: String,
        repo_slug: String,
    },

    #[error("unowned project memory directory `projects/{slug}/` matches zero registered projects")]
    UnownedProjectScope { slug: String },

    #[error(
        "ambiguous repository memory directory `repos/{slug}/` contains both direct legacy files and matches a registered project slug; migrate legacy files to `repos/<project_slug>/<repo_slug>/`"
    )]
    AmbiguousProjectRepoDirectory { slug: String },

    #[error("git memory operation failed: {0}")]
    Git(String),
}

pub type MemoryResult<T> = Result<T, MemoryError>;
