use std::fmt;

pub type Result<T> = std::result::Result<T, CaptureError>;

#[derive(Debug)]
pub enum CaptureError {
    /// More pixels than one picture may have.
    TooLarge,
    OutOfMemory,
    /// The pixel data does not fit the given width and height, or they are zero.
    WrongSize,
    Windows(windows::core::Error),
    Io(std::io::Error),
}

impl fmt::Display for CaptureError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            CaptureError::TooLarge => f.write_str("The picture is too large."),
            CaptureError::OutOfMemory => f.write_str("There is not enough memory."),
            CaptureError::WrongSize => f.write_str("The picture has the wrong size."),
            // Codes without a system text would leave the user with an empty message.
            CaptureError::Windows(e) if e.message().is_empty() => write!(f, "0x{:08X}", e.code().0),
            CaptureError::Windows(e) => f.write_str(e.message().trim()),
            CaptureError::Io(e) => write!(f, "{e}"),
        }
    }
}

impl std::error::Error for CaptureError {}

impl From<windows::core::Error> for CaptureError {
    fn from(e: windows::core::Error) -> Self {
        CaptureError::Windows(e)
    }
}

impl From<std::io::Error> for CaptureError {
    fn from(e: std::io::Error) -> Self {
        CaptureError::Io(e)
    }
}
