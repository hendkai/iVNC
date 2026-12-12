mod auth;
mod session;
mod zrle;

#[cfg(test)]
pub(crate) use session::detached_sender;
pub use session::{
    AuthenticationMethod, ClientCommand, ClientSender, ColorMode, ConnectionOptions, CursorShape,
    FrameUpdate, PerformanceMode, PerformanceStats, ServerEvent, spawn_session,
};
#[cfg(test)]
pub(crate) mod testkit;
