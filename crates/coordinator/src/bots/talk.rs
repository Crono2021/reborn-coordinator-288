//! Who is talking to whom in a topic, so that a bot that answers what is said
//! to the group does not step into the conversations of others.
//!
//! A message is open to the bot when the topic was quiet, when only its author
//! has talked since then, or when it follows what the bot told that person. As
//! soon as somebody else joins in, the bot leaves them to it until it is called
//! or the topic goes quiet again.

/// Without messages for this long, the next one starts a conversation.
const QUIET_SECS: i64 = 300;
/// Messages of others after which an answer nobody asked for comes late.
const MOST_OTHERS: u32 = 1;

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
    open_to: Option<i64>,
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
    others: u32,
    /// To be answered whatever happens meanwhile.
    sure: bool,
    /// The answer is being written: nothing else joins it.
    writing: bool,
}

impl Pending {
    fn in_time(&self) -> bool {
        self.sure || self.others <= MOST_OTHERS
    }
}

impl Talk {
    /// Notes a message and says whether it is open to the bot.
    pub fn hears(&mut self, from: i64, at: i64, called: bool, for_another: bool) -> bool {
        let starts = self.last.is_none_or(|(_, t)| at - t >= QUIET_SECS);
        let follows = matches!(self.last, Some((Speaker::Bot(to), _)) if to == from);
        let open = called || (!for_another && (starts || follows || self.open_to == Some(from)));
        self.open_to = open.then_some(from);
        self.last = Some((Speaker::Person(from), at));
        for p in &mut self.pending {
            p.others += u32::from(p.from != from);
        }
        // Whoever was going to be answered is now talking to somebody else.
        if !open {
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
                others: 0,
                sure: false,
                writing: false,
            },
            |i| self.pending.remove(i),
        );
        p.numbers.push(n);
        p.called |= called;
        p.sure |= sure;
        p.others = 0;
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

    /// It was not for the bot after all.
    pub fn not_for_bot(&mut self, from: i64) {
        if self.open_to == Some(from) {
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
    const EVA: i64 = 3;

    #[test]
    fn joins_what_opens_a_conversation_and_then_lets_it_flow() {
        let mut t = Talk::default();
        assert!(t.hears(ANA, 1_000, false, false), "it was quiet");
        t.answered(ANA, 1_020);
        assert!(!t.hears(LUIS, 1_030, false, false), "not said to the bot");
        assert!(!t.hears(ANA, 1_040, false, false), "now they talk");
        assert!(!t.hears(LUIS, 1_339, false, false), "not quiet for long");
        assert!(t.hears(LUIS, 1_639, false, false), "five minutes");
    }

    #[test]
    fn goes_on_with_whoever_it_answered() {
        let mut t = Talk::default();
        t.hears(ANA, 1_000, false, false);
        t.answered(ANA, 1_020);
        assert!(t.hears(ANA, 1_030, false, false));
        assert!(t.hears(ANA, 1_031, false, false), "in two messages");
        t.answered(ANA, 1_050);
        assert!(!t.hears(ANA, 1_060, false, true), "answers another");
        assert!(!t.hears(ANA, 1_061, false, false));
    }

    #[test]
    fn whoever_calls_it_is_always_heard() {
        let mut t = Talk::default();
        t.hears(ANA, 1_000, false, false);
        t.hears(LUIS, 1_001, false, false);
        assert!(t.hears(ANA, 1_002, true, true));
        assert!(t.hears(ANA, 1_003, false, false), "still telling it");
        assert!(!t.hears(LUIS, 1_004, false, false));
    }

    #[test]
    fn what_others_talk_about_meanwhile_leaves_it_out() {
        let mut t = Talk::default();
        t.hears(ANA, 1_000, false, false);
        t.wait(ANA, 1, false, false, "hola", "");
        t.hears(LUIS, 1_001, false, false);
        assert!(t.take(1).is_some(), "one answer more is no trouble");
        t.hears(EVA, 1_002, false, false);
        assert!(!t.finish(1), "they went on while it was writing");

        t.wait(ANA, 1, false, false, "hola", "");
        t.hears(LUIS, 1_001, false, false);
        t.hears(EVA, 1_002, false, false);
        assert!(t.take(1).is_none(), "too late");

        t.wait(ANA, 1, false, false, "hola", "");
        t.hears(LUIS, 1_001, false, false);
        t.hears(ANA, 1_002, false, false);
        assert!(t.take(1).is_none(), "she is talking to Luis");

        t.wait(ANA, 1, true, true, "bot, hola", "");
        for _ in 0..5 {
            t.hears(LUIS, 1_001, false, false);
        }
        assert!(t.take(1).is_some(), "she called it");
    }

    #[test]
    fn several_messages_of_one_person_are_answered_once() {
        let mut t = Talk::default();
        t.hears(ANA, 1_000, true, false);
        t.wait(ANA, 1, true, true, "bot", "lo de antes");
        assert!(t.hears(ANA, 1_002, false, false));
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
        t.hears(ANA, 1_000, false, false);
        t.not_for_bot(ANA);
        assert!(!t.hears(ANA, 1_001, false, false));
    }

    #[test]
    fn answering_one_does_not_cut_off_another() {
        let mut t = Talk::default();
        t.hears(ANA, 1_000, true, false);
        t.hears(LUIS, 1_010, true, false);
        t.answered(ANA, 1_015);
        assert!(t.hears(LUIS, 1_020, false, false), "still asking");
    }
}
