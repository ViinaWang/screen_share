//! Remote control: who may control the shared display ([`state`]) and how their input reaches
//! Windows ([`inject`]). Only whole-display shares can be controlled.

pub mod inject;
pub mod keymap;
pub mod state;

pub use inject::{Injector, flash_window};
pub use state::{ControlState, KeyDecision, Notify};
