//! What stays unsent in a chat that isn't open: said in its row, and kept while the app isn't running.

use pz::chats::draft;
use pz::chats::draft::Draft;
use pz::media::voice::Recorder;

use super::*;
use crate::message::one_line;
use crate::record::LEAST_MS;

impl Kept {
    /// Without what is only an edit.
    fn own(&self) -> (&SharedString, Option<&About>) {
        match &self.about {
            Some(about) if about.edit => (&self.before.0, self.before.1.as_ref()),
            about => (&self.draft, about.as_ref()),
        }
    }

    pub fn line(&self) -> Option<String> {
        let text = one_line(self.own().0);
        match self.items.len() {
            _ if self.take.is_some() => Some("Voice message".into()),
            _ if !text.is_empty() => Some(text),
            0 => None,
            1 => Some("1 attachment".into()),
            many => Some(format!("{many} attachments")),
        }
    }

    /// What was recorded ends here if it is `last`, and is left out otherwise.
    // ponytail: attachments aren't kept. Pasted ones would need a file of their own.
    pub fn to_store(&self, last: bool) -> Option<Draft> {
        let (text, about) = self.own();
        let voice = self.take.as_ref().filter(|_| last).and_then(|take| {
            let mut recorder = take.recorder.lock().ok()?;
            let note = recorder.end().ok().filter(|it| it.ms >= LEAST_MS)?;
            Some(draft::Voice { data: note.data, ms: note.ms, loud: recorder.loud().to_vec() })
        });
        let reply = about.map(|it| draft::Reply { id: it.id.clone(), dispatch: it.dispatch.clone(), name: it.name.to_string(), text: it.text.to_string() });
        (voice.is_some() || !text.trim().is_empty()).then(|| Draft { text: text.to_string(), reply, voice })
    }

    pub fn stored(draft: Draft) -> Self {
        let take = draft.voice.and_then(|it| Recorder::again(it.data, it.ms, it.loud).ok());
        Self {
            draft: draft.text.into(),
            about: draft.reply.map(|it| About { edit: false, id: it.id, dispatch: it.dispatch, name: it.name.into(), text: it.text.into() }),
            take: take.map(|it| Take::of(Arc::new(Mutex::new(it)))),
            ..Self::default()
        }
    }
}
