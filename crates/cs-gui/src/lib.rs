//! ClipSieve desktop application.
//!
//! The crate is split so that each part can be reasoned about alone:
//!
//! - [engine] owns the worker thread and is the only code that touches the pipeline;
//! - [model] projects the database into what the pages render;
//! - [state] holds the window's data, [session] remembers it between runs and
//!   [config] resolves the configuration file;
//! - [theme] and [icons] are the design system;
//! - [components] are the shared widgets;
//! - [shell] and [pages] draw the chrome and the content;
//! - [app] wires those together and implements [eframe::App].
//!
//! Nothing here links ffmpeg, ONNX or SQLite directly: the crate depends on
//! cs-pipeline and cs-core only, which is what keeps the interface crate cheap to
//! rebuild and impossible to accidentally block on a decode.
#![forbid(unsafe_code)]
#![warn(missing_docs)]

pub mod app;
pub mod components;
pub mod config;
pub mod engine;
pub mod icons;
pub mod model;
pub mod pages;
pub mod session;
pub mod shell;
pub mod state;
pub mod theme;

pub use app::ClipSieveApp;
