pub mod manager;
pub mod overlay;
pub mod tray;

#[derive(Debug, Clone)]
pub enum OverlayState {
    Hidden,
    Listening { partial: String },
    Processing,
    Done(String),
    Cancelled,
    Error(String),
}
