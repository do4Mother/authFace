use thiserror::Error;

#[derive(Error, Debug)]
pub enum FaceAuthError {
    #[error("IO error: {0}")]
    Io(#[from] std::io::Error),

    #[error("Image error: {0}")]
    Image(#[from] image::ImageError),

    #[error("Inference error: {0}")]
    Inference(String),

    #[error("Verification failed: {0}")]
    VerificationFailed(String),

    #[error("no infrared camera found")]
    NoCamera,

    #[error(
        "{device} is not a built-in camera; to use it anyway, set \
         allow_external_camera = true in /etc/face-auth.toml"
    )]
    ExternalCamera { device: String },

    #[error(
        "{device} is not a built-in camera; remove the `device` setting that names it \
         to find the built-in one, or to use it anyway, set \
         allow_external_camera = true in /etc/face-auth.toml"
    )]
    ConfiguredExternalCamera { device: String },

    #[error(
        "face unlock is paused after 5 failed scans; use the password, or wait {minutes} min"
    )]
    Paused { minutes: u64 },

    #[error("cannot read {path}; use the password, and delete that file with sudo")]
    DamagedLimit { path: String },

    #[error("the camera is in use by another program")]
    CameraBusy,

    #[error("No embeddings found for user")]
    NoEmbeddings,

    #[error("Invalid embedding format")]
    InvalidEmbeddingFormat,

    #[error(
        "saved face is from an older version; enrol again with: sudo face-enroll --user {user}"
    )]
    OutdatedEmbeddings { user: String },

    #[error("No face detected in frame")]
    NoFaceDetected,
}

pub type Result<T> = std::result::Result<T, FaceAuthError>;