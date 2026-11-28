//! What a URL of the scheme or a second start asks of the running program

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum WindowRequest {
    /// Shows the window with its current tab
    Show,
    /// Shows the window with the tab "Einstellungen", for example after a
    /// click on the notification of the first run in the background
    ShowSettings,
}
