pub mod chord_fsm;
pub mod win_hook;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HotkeyCommand {
    StartRecording,
    StopRecording,
    CancelRecording,
}
