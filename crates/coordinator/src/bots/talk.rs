//! Who is talking to whom in a topic, so that a bot that answers what is said
//! to the group does not step into the conversations of others.
//!
//! A message is open to the bot when the topic was quiet, when only its author
//! has talked since then, or when it follows what the bot told that person. As
//! soon as somebody else joins in, the bot leaves them to it until it is called
//! or the topic goes quiet again.

/// Why the bot may answer a message.
#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Open {
    /// It calls the bot.
    Called,
    /// It goes on with what the bot told that person.
    Follows,
    /// It breaks the silence: people go first.
    Starts,
}

#[derive(Clone, Copy, PartialEq)]
enum Speaker {
    Person(i64),
    /// The bot, answering this person.
    Bot(i64),
}

#[derive(Default)]
pub struct Talk {
    last: Option<(Speaker, i64)>,
    /// Who the bot may still answer without being called.
    open_to: Option<(i64, Open)>,
    pending: Vec<Pending>,
}

/// What the bot is about to answer.
#[derive(Clone)]
pub struct Pending {
    /// Its messages: several of one person are answered together.
    pub numbers: Vec<u64>,
    pub called: bool,
    pub text: String,
    pub quoted: String,
    from: i64,
    /// Somebody else has written since.
    others: bool,
    /// To be answered whatever happens meanwhile.
    sure: bool,
    /// The answer is being written: nothing else joins it.
    writing: bool,
}

impl Pending {
    fn in_time(&self) -> bool {
        self.sure || !self.others
    }
}

impl Talk {
    /// Notes a message and says whether it is open to the bot. `quiet` are the
    /// seconds without messages after which the next one starts a conversation.
    pub fn hears(
        &mut self,
        from: i64,
        at: i64,
        quiet: i64,
        called: bool,
        for_another: bool,
    ) -> Option<Open> {
        let open = if called {
            Some(Open::Called)
        } else if for_another {
            None
        } else if self.last.is_none_or(|(_, t)| at - t >= quiet) {
            Some(Open::Starts)
        } else if matches!(self.last, Some((Speaker::Bot(to), _)) if to == from) {
            Some(Open::Follows)
        } else {
            // In several messages.
            let before = self.open_to.filter(|(who, _)| *who == from);
            before.map(|(_, why)| match why {
                Open::Starts => Open::Starts,
                _ => Open::Follows,
            })
        };
        self.open_to = open.map(|why| (from, why));
        self.last = Some((Speaker::Person(from), at));
        for p in &mut self.pending {
            p.others |= p.from != from;
        }
        // Whoever was going to be answered is now talking to somebody else.
        if open.is_none() {
            self.pending.retain(|p| p.sure || p.from != from);
        }
        open
    }

    /// Leaves a message to be answered. It joins the one of the same person
    /// that is still waiting. A `sure` one does not depend on what others say.
    pub fn wait(&mut self, from: i64, n: u64, called: bool, sure: bool, text: &str, quoted: &str) {
        let before = self
            .pending
            .iter()
            .position(|p| p.from == from && !p.writing);
        let mut p = before.map_or_else(
            || Pending {
                numbers: Vec::new(),
                called: false,
                text: String::new(),
                quoted: String::new(),
                from,
                others: false,
                sure: false,
                writing: false,
            },
            |i| self.pending.remove(i),
        );
        p.numbers.push(n);
        p.called |= called;
        p.sure |= sure;
        p.others = false;
        if !p.text.is_empty() {
            p.text.push('\n');
        }
        p.text.push_str(text);
        if !quoted.is_empty() {
            p.quoted = quoted.to_string();
        }
        self.pending.push(p);
    }

    /// The time to answer message `n` has come: `None` if a later one took its
    /// place or the conversation went on without the bot. Until
    /// [`Self::finish`] it still notices what others say.
    pub fn take(&mut self, n: u64) -> Option<Pending> {
        let i = self
            .pending
            .iter()
            .position(|p| p.numbers.last() == Some(&n))?;
        if !self.pending[i].in_time() {
            self.pending.remove(i);
            return None;
        }
        self.pending[i].writing = true;
        Some(self.pending[i].clone())
    }

    /// The answer to message `n` is written: whether it still makes sense.
    pub fn finish(&mut self, n: u64) -> bool {
        let i = self
            .pending
            .iter()
            .position(|p| p.numbers.last() == Some(&n));
        i.is_some_and(|i| self.pending.remove(i).in_time())
    }

    /// Forgets what was waiting of a person, to answer it for another reason.
    /// `false` if its answer is already being written.
    pub fn take_over(&mut self, from: i64) -> bool {
        if self.pending.iter().any(|p| p.from == from && p.writing) {
            return false;
        }
        self.pending.retain(|p| p.from != from);
        true
    }

    /// It was not for the bot after all.
    pub fn not_for_bot(&mut self, from: i64) {
        if self.open_to.is_some_and(|(who, _)| who == from) {
            self.open_to = None;
        }
    }

    /// The bot has answered `to`.
    pub fn answered(&mut self, to: i64, at: i64) {
        self.last = Some((Speaker::Bot(to), at));
        // Somebody else may be talking to it meanwhile.
        self.not_for_bot(to);
    }

    /// Nobody is going to answer what was waiting.
    pub fn forget_pending(&mut self) {
        self.pending.clear();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const ANA: i64 = 1;
    const LUIS: i64 = 2;

    #[test]
    fn joins_what_opens_a_conversation_and_then_lets_it_flow() {
        let mut t = Talk::default();
        assert!(
            t.hears(ANA, 1_000, 300, false, false).is_some(),
            "it was quiet"
        );
        t.answered(ANA, 1_020);
        assert!(
            t.hears(LUIS, 1_030, 300, false, false).is_none(),
            "not said to the bot"
        );
        assert!(
            t.hears(ANA, 1_040, 300, false, false).is_none(),
            "now they talk"
        );
        assert!(
            t.hears(LUIS, 1_339, 300, false, false).is_none(),
            "not quiet for long"
        );
        assert!(
            t.hears(LUIS, 1_639, 300, false, false).is_some(),
            "five minutes"
        );
    }

    #[test]
    fn goes_on_with_whoever_it_answered() {
        let mut t = Talk::default();
        t.hears(ANA, 1_000, 300, false, false);
        t.answered(ANA, 1_020);
        assert!(t.hears(ANA, 1_030, 300, false, false).is_some());
        assert!(
            t.hears(ANA, 1_031, 300, false, false).is_some(),
            "in two messages"
        );
        t.answered(ANA, 1_050);
        assert!(
            t.hears(ANA, 1_060, 300, false, true).is_none(),
            "answers another"
        );
        assert!(t.hears(ANA, 1_061, 300, false, false).is_none());
    }

    #[test]
    fn whoever_calls_it_is_always_heard() {
        let mut t = Talk::default();
        t.hears(ANA, 1_000, 300, false, false);
        t.hears(LUIS, 1_001, 300, false, false);
        assert!(t.hears(ANA, 1_002, 300, true, true).is_some());
        assert!(
            t.hears(ANA, 1_003, 300, false, false).is_some(),
            "still telling it"
        );
        assert!(t.hears(LUIS, 1_004, 300, false, false).is_none());
    }

    #[test]
    fn what_others_talk_about_meanwhile_leaves_it_out() {
        let mut t = Talk::default();
        t.hears(ANA, 1_000, 300, false, false);
        t.wait(ANA, 1, false, false, "hola", "");
        t.hears(LUIS, 1_001, 300, false, false);
        assert!(t.take(1).is_none(), "somebody else goes first");

        t.wait(ANA, 1, false, false, "hola", "");
        assert!(t.take(1).is_some());
        t.hears(LUIS, 1_002, 300, false, false);
        assert!(!t.finish(1), "somebody wrote while it did");

        t.wait(ANA, 1, false, false, "hola", "");
        t.hears(LUIS, 1_001, 300, false, false);
        t.hears(ANA, 1_002, 300, false, false);
        assert!(t.take(1).is_none(), "she is talking to Luis");

        t.wait(ANA, 1, true, true, "bot, hola", "");
        for _ in 0..5 {
            t.hears(LUIS, 1_001, 300, false, false);
        }
        assert!(t.take(1).is_some(), "she called it");
    }

    #[test]
    fn several_messages_of_one_person_are_answered_once() {
        let mut t = Talk::default();
        t.hears(ANA, 1_000, 300, true, false);
        t.wait(ANA, 1, true, true, "bot", "lo de antes");
        assert!(t.hears(ANA, 1_002, 300, false, false).is_some());
        t.wait(ANA, 2, false, false, "qué tal", "");
        t.wait(LUIS, 3, true, true, "bot, y yo?", "");
        assert!(t.take(1).is_none());
        let p = t.take(2).unwrap();
        assert_eq!((p.numbers, p.called), (vec![1, 2], true));
        assert_eq!(
            (p.text.as_str(), p.quoted.as_str()),
            ("bot\nqué tal", "lo de antes")
        );
        assert!(t.take(3).is_some());
        // One that comes while it writes is answered apart.
        t.wait(ANA, 4, false, false, "otra cosa", "");
        assert!(t.finish(2) && !t.finish(2));
        assert!(t.take(4).is_some());
    }

    #[test]
    fn what_was_for_someone_else_closes_the_conversation() {
        let mut t = Talk::default();
        t.hears(ANA, 1_000, 300, false, false);
        t.not_for_bot(ANA);
        assert!(t.hears(ANA, 1_001, 300, false, false).is_none());
    }

    #[test]
    fn answering_one_does_not_cut_off_another() {
        let mut t = Talk::default();
        t.hears(ANA, 1_000, 300, true, false);
        t.hears(LUIS, 1_010, 300, true, false);
        t.answered(ANA, 1_015);
        assert!(
            t.hears(LUIS, 1_020, 300, false, false).is_some(),
            "still asking"
        );
    }

    #[test]
    fn tells_who_breaks_the_silence_from_who_talks_to_it() {
        let mut t = Talk::default();
        let mut says = |who, at, called| t.hears(who, at, 300, called, false);
        assert_eq!(says(ANA, 1_000, false), Some(Open::Starts));
        assert_eq!(says(ANA, 1_005, false), Some(Open::Starts));
        assert_eq!(says(ANA, 1_010, true), Some(Open::Called));
        assert_eq!(says(ANA, 1_015, false), Some(Open::Follows));
        t.answered(ANA, 1_030);
        let why = t.hears(ANA, 1_040, 300, false, false);
        assert_eq!(why, Some(Open::Follows));
    }
}
