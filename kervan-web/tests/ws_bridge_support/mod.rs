//! Shared harness for the live `/ws` bridge tests.
#![allow(dead_code)]

mod daemon;
mod net;

pub use net::{read_frame, read_text, send_text, TestEnv};
