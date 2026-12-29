use thiserror::Error;

#[derive(Debug, Error)]
pub enum Error {
    #[error("WGSL parse error: {0}")]
    Parse(String),
    #[error("entry point '{0}' not found")]
    NoEntry(String),
    #[error("unsupported on the CPU runtime: {0}")]
    Unsupported(String),
    #[error("missing buffer for @group({0}) @binding({1})")]
    MissingBuffer(u32, u32),
    #[error("buffer @group({group}) @binding({binding}) is {got} floats, which is not a multiple of {stride}")]
    BadBuffer { group: u32, binding: u32, got: usize, stride: usize },
    #[error("shader error: {0}")]
    Runtime(String),
}
