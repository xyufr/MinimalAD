//! High-performance Windows disk space analyzer:
//! - Compact arena/slab `DiskNodeStore` with u32 node IDs and flat string pool
//! - Native Win32 `FileIdBothDirectoryInfo` + `GetCompressedFileSizeW` (compressed/sparse/OneDrive)
//! - Hard-link `FileId` deduplication and `IO_REPARSE_TAG_NAME_SURROGATE` link safety
//! - Adaptive bounded parallel scanning (auto-tuned for SSD/HDD/Network) with Pause/Cancel
//! - Top-K min-heap large files, file-type breakdown, squarified interactive Treemap, safe deletion

pub mod deletion;
pub mod reader;
pub mod scanner;
pub mod store;
pub mod treemap;

pub use deletion::{DeleteOutcome, DiskDeletion};
pub use scanner::{DiskScanProgress, DiskUsageScanner, DiskVolume, ScanControl, list_volumes};
pub use store::{DiskFileType, DiskNode, DiskScanTree, DiskSort, extension_from};
pub use treemap::{TreemapRect, TreemapTile, compute_treemap};
