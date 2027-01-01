//! Everything the desktop app does that does not need a window: the recorder, interactive
//! device sessions, and the run view model. Kept GUI-free so it is tested like the engine
//! (`xtask check-engine-deps` enforces it).

pub mod about;
pub mod beside;
pub mod cli_setup;
pub mod clip;
pub mod complete;
pub mod direct;
pub mod env;
pub mod files;
pub mod finger;
pub mod fullpage;
pub mod latest;
pub mod lines;
pub mod live;
pub mod look;
pub mod mark;
pub mod orbiting;
pub mod panels;
pub mod perf_view;
pub mod pointer;
pub mod power;
pub mod progress;
pub mod record;
pub mod results;
pub mod runs;
pub mod runview;
pub mod session;
pub mod setup;
pub mod shortcuts;
pub mod shot;
pub mod status;
pub mod subflow;
pub mod text;
pub mod timing;
pub mod tree;
pub mod typed;
pub mod waiting;
pub mod wayland;

pub use record::{Gesture, Recorded, element_at, record, record_assert, record_text};
pub use runview::{JobView, RunView, StepView};
pub use session::{DeviceSources, Snapshot, StepError, run_step, snapshot};
