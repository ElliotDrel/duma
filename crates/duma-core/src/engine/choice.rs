//! One explicit decision for one live job. Dropping the task, timing out, or
//! clicking an old overlay can never authorize a later replacement.
use super::{UiEvent, UiSink};
use std::collections::BTreeMap;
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

static PENDING: Mutex<BTreeMap<Uuid, oneshot::Sender<FormattingChoice>>> =
    Mutex::new(BTreeMap::new());

pub fn answer_formatting(run_id: Uuid, choice: FormattingChoice) {
    if let Some(send) = PENDING
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .remove(&run_id)
    {
        let _ = send.send(choice);
    }
}

struct Request(Uuid, UiSink);
impl Drop for Request {
    fn drop(&mut self) {
        answer_formatting(self.0, FormattingChoice::Cancel);
        (self.1)(UiEvent::Formatting {
            run_id: self.0,
            open: false,
        });
    }
}

pub(super) async fn ask(ui: &UiSink, run_id: Uuid) -> bool {
    let (send, receive) = oneshot::channel();
    PENDING
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .insert(run_id, send);
    let _request = Request(run_id, std::sync::Arc::clone(ui));
    ui(UiEvent::Formatting { run_id, open: true });
    matches!(
        tokio::time::timeout(Duration::from_secs(20), receive).await,
        Ok(Ok(FormattingChoice::Plain))
    )
}
