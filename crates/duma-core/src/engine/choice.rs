//! One explicit decision for one live job. Dropping the task, timing out, or
//! clicking an old overlay can never authorize a later replacement.
use super::{UiEvent, UiSink};
use std::sync::Mutex;
use std::time::Duration;
use tokio::sync::oneshot;
use uuid::Uuid;

#[derive(Debug, Clone, Copy, serde::Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum FormattingChoice {
    Plain,
    Cancel,
}

// Only one prompt fits on the overlay. Keep model and delivery work outside this lock.
static DISPLAY: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());
type Reply = (Uuid, oneshot::Sender<FormattingChoice>);
static PENDING: Mutex<Option<Reply>> = Mutex::new(None);

pub(super) fn visible() -> Option<Uuid> {
    PENDING
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .as_ref()
        .map(|(id, _)| *id)
}

pub fn answer_formatting(run_id: Uuid, choice: FormattingChoice) {
    if let Some((_, send)) = PENDING
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .take_if(|(id, _)| *id == run_id)
    {
        let _ = send.send(choice);
    }
}

struct Request<'a>(Uuid, &'a UiSink);
impl Drop for Request<'_> {
    fn drop(&mut self) {
        answer_formatting(self.0, FormattingChoice::Cancel);
        (self.1)(UiEvent::Formatting {
            run_id: self.0,
            open: false,
        });
    }
}

pub(super) async fn ask(ui: &UiSink, run_id: Uuid) -> bool {
    // Drop the request (and close its UI) before letting the next timer start.
    let _display = DISPLAY.lock().await;
    let (send, receive) = oneshot::channel();
    *PENDING
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner) = Some((run_id, send));
    let _request = Request(run_id, ui);
    ui(UiEvent::Formatting { run_id, open: true });
    matches!(
        tokio::time::timeout(Duration::from_secs(20), receive).await,
        Ok(Ok(FormattingChoice::Plain))
    )
}
