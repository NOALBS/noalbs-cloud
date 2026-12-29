mod authorize;
pub(crate) mod cors;
pub(crate) mod management;
pub(crate) mod protocol;
pub(crate) mod validation;

pub use authorize::consent_openapi;

#[cfg(test)]
mod tests;
