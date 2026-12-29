//! Word-list matching on the person's remarks. No models, no interpretation:
//! every result carries the words that produced it.
//!
//! Input is mostly dictated speech, so punctuation is used when present but
//! never required. Lists cover English and German and are applied together.

use crate::model::{Cue, CueKind, Sentiment};

pub fn sentiment(text: &str) -> Sentiment {
    let words = words(text);
    let mut s = Sentiment::default();
    let mut i = 0;
    while i < words.len() {
        let Some(term) = term_at(&words, i) else {
            i += 1;
            continue;
        };
        if let Some((from, to, positive)) = judge(&words, i, &term) {
            let found = text[words[from].start..words[to].end].to_string();
            if positive { s.positive.push(found) } else { s.negative.push(found) }
        }
        i += term.len;
    }
    s.score = s.positive.len() as i32 - s.negative.len() as i32;
    s.label = match (s.positive.is_empty(), s.negative.is_empty()) {
        (false, true) => "positive",
        (true, false) => "negative",
        (false, false) => "mixed",
        (true, true) => "none",
    }
    .into();
    s
}

/// Self-corrections, tentative wording, emphasis and questions.
pub fn cues(text: &str) -> Vec<Cue> {
    let words = words(text);
    let mut found: Vec<(usize, Cue)> = Vec::new();
    let cue = |kind, from: usize, to: usize| Cue { kind, phrase: text[words[from].start..words[to].end].to_string() };

    // Longest phrase first, and each word is used once: "never mind" is a
    // self-correction, not also the emphasis "never".
    let mut i = 0;
    while i < words.len() {
        let best = CUES
            .iter()
            .flat_map(|(kind, list)| list.split(',').map(move |p| (*kind, p)))
            .filter_map(|(kind, p)| phrase_len(&words, i, p, |a, b| a.sentence == b.sentence).map(|n| (n, kind)))
            .max_by_key(|(n, _)| *n);
        match best {
            Some((n, kind)) => {
                if let Some(kind) = kind {
                    found.push((i, cue(kind, i, i + n - 1)));
                }
                i += n;
            }
            None => i += 1,
        }
    }

    // Questions, at most one per sentence. They may overlap other cues.
    let mut first = 0;
    while first < words.len() {
        let sentence = words[first].sentence;
        let end = first + words[first..].iter().take_while(|w| w.sentence == sentence).count();
        let mut start = first;
        while start + 1 < end && LEAD_INS.split_whitespace().any(|l| words[start].norm == l) {
            start += 1;
        }
        let phrase = (first..end).find_map(|i| {
            let lists = [Some(QUESTION_ANYWHERE), (i == start).then_some(QUESTION_AT_START)];
            lists
                .into_iter()
                .flatten()
                .flat_map(|l| l.split(','))
                .find_map(|p| phrase_len(&words, i, p, |a, b| a.sentence == b.sentence))
                .map(|n| (i, i + n - 1))
        });
        if let Some((from, to)) = phrase {
            found.push((from, cue(CueKind::Question, from, to)));
        } else if let Some(i) = (first..end).find(|&i| words[i].asks) {
            found.push((i, Cue { kind: CueKind::Question, phrase: "?".into() }));
        }
        first = end;
    }

    found.sort_by_key(|(i, _)| *i);
    found.into_iter().map(|(_, c)| c).collect()
}

struct Word {
    start: usize,
    end: usize,
    /// Lowercase, umlauts spelled out, so "schön" and "schoen" are one word.
    norm: String,
    /// Changes at any punctuation. Negation does not reach across.
    clause: u32,
    /// Changes at the end of a sentence.
    sentence: u32,
    /// A question mark follows.
    asks: bool,
}

fn is_apostrophe(c: char) -> bool {
    matches!(c, '\'' | '’' | '‘' | 'ʼ')
}

fn push_folded(out: &mut String, c: char) {
    match c {
        '\u{308}' => out.push('e'), // decomposed umlaut
        '\u{300}'..='\u{36f}' => {}
        c if is_apostrophe(c) => out.push('\''),
        c => {
            for l in c.to_lowercase() {
                match l {
                    'ä' => out.push_str("ae"),
                    'ö' => out.push_str("oe"),
                    'ü' => out.push_str("ue"),
                    'ß' => out.push_str("ss"),
                    l => out.push(l),
                }
            }
        }
    }
}

fn fold(s: &str) -> String {
    let mut out = String::new();
    s.chars().for_each(|c| push_folded(&mut out, c));
    out
}

fn words(text: &str) -> Vec<Word> {
    let mut words = Vec::<Word>::new();
    let (mut clause, mut sentence) = (0, 0);
    let mut current: Option<Word> = None;
    let mut chars = text.char_indices().peekable();
    while let Some((i, c)) = chars.next() {
        let inside = c.is_alphanumeric()
            || (current.is_some()
                && (('\u{300}'..='\u{36f}').contains(&c)
                    || (is_apostrophe(c) && chars.peek().is_some_and(|(_, n)| n.is_alphabetic()))));
        if inside {
            let w = current.get_or_insert_with(|| Word { start: i, end: i, norm: String::new(), clause, sentence, asks: false });
            w.end = i + c.len_utf8();
            push_folded(&mut w.norm, c);
            continue;
        }
        words.extend(current.take());
        match c {
            '.' | '!' | '?' | ';' | '…' | '\n' => {
                clause += 1;
                sentence += 1;
                if c == '?' {
                    if let Some(w) = words.last_mut() {
                        w.asks = true;
                    }
                }
            }
            ',' | ':' | '(' | ')' | '"' | '“' | '”' | '„' | '—' | '–' => clause += 1,
            _ => {}
        }
    }
    words.extend(current);
    words
}

/// Number of words if the space-separated `phrase` starts at `i`.
fn phrase_len(words: &[Word], i: usize, phrase: &str, joined: fn(&Word, &Word) -> bool) -> Option<usize> {
    let mut n = 0;
    for part in phrase.split_whitespace() {
        let w = words.get(i + n)?;
        if w.norm != fold(part) || !joined(&words[i], w) {
            return None;
        }
        n += 1;
    }
    (n > 0).then_some(n)
}

// ---- sentiment lists -------------------------------------------------------

#[derive(Clone, Copy, PartialEq)]
enum Rule {
    Plain,
    /// German verb: "nicht" may follow it ("gefällt mir nicht").
    Verb,
    /// Only meaningful when negated: "doesn't work".
    OnlyNegated,
    /// "like" counts after "I"/"we" or in "don't like", not as a filler word.
    Like,
    /// "love", but not the request "I would love".
    Love,
    /// "mag ich", not "das mag sein".
    Mag,
    /// Does not count when the next word is one of these.
    NotBefore(&'static str),
}

struct Term {
    len: usize,
    positive: bool,
    rule: Rule,
}

const PHRASES_POSITIVE: &str = "makes sense,make sense,made sense,macht sinn,ergibt sinn,well done";
const PHRASES_NEGATIVE: &str = "makes no sense,make no sense,keinen sinn,kein sinn,hard to,difficult to,schwer zu,\
    too small,too big,too large,too much,too many,too long,too short,too slow,too dark,too light,too busy,\
    zu klein,zu groß,zu viel,zu viele,zu lang,zu kurz,zu langsam,zu eng,zu dunkel,zu hell";

const POSITIVE: &str = "good great nice excellent perfect awesome amazing beautiful helpful useful intuitive easy \
    fantastic wonderful solid smooth cool happy elegant brilliant impressive fine readable fast works worked super klasse";
const NEGATIVE: &str = "bad wrong broken bug bugs buggy crash crashes crashed fails failed failing ugly confusing \
    confused annoying slow terrible awful horrible useless messy cluttered missing problem problems issue issues \
    weird strange difficult unclear unreadable unusable hate hates hated worse worst poor laggy glitchy sucks \
    frustrating cramped inconsistent misaligned fehler probleme fehlt fehlen nervig";
/// German adjectives, also matched with the endings -e, -er, -es, -en, -em.
const DE_POSITIVE: &str = "gut toll schön prima perfekt ausgezeichnet hervorragend großartig genial klar \
    übersichtlich hilfreich nützlich intuitiv angenehm gelungen stimmig";
const DE_NEGATIVE: &str = "schlecht falsch kaputt hässlich verwirrend unklar unübersichtlich langsam schwierig \
    umständlich störend komisch seltsam unnötig überflüssig unlesbar blöd doof schrecklich furchtbar mies unschön schlimm";
const DE_VERBS_POSITIVE: &str = "gefällt gefallen funktioniert funktionieren passt klappt";
const DE_VERBS_NEGATIVE: &str = "stört stören nervt nerven hakt";
const ONLY_NEGATED: &str = "work working help helps fit fits sense richtig";

fn listed(list: &str, norm: &str) -> bool {
    list.split_whitespace().any(|w| fold(w) == norm)
}

fn inflected(list: &str, norm: &str) -> bool {
    list.split_whitespace().any(|w| {
        norm.strip_prefix(fold(w).as_str()).is_some_and(|end| matches!(end, "" | "e" | "er" | "es" | "en" | "em"))
    })
}

fn term_at(words: &[Word], i: usize) -> Option<Term> {
    let phrase = [(PHRASES_POSITIVE, true), (PHRASES_NEGATIVE, false)]
        .into_iter()
        .flat_map(|(list, positive)| list.split(',').map(move |p| (p, positive)))
        .filter_map(|(p, positive)| {
            let len = phrase_len(words, i, p, |a, b| a.clause == b.clause)?;
            Some(Term { len, positive, rule: Rule::Plain })
        })
        .max_by_key(|t| t.len);
    if phrase.is_some() {
        return phrase;
    }
    let w = words[i].norm.as_str();
    let (positive, rule) = match w {
        "like" | "likes" | "liked" => (true, Rule::Like),
        "love" | "loves" | "loved" => (true, Rule::Love),
        "mag" => (true, Rule::Mag),
        "clean" => (true, Rule::NotBefore("up")),
        "clear" => (true, Rule::NotBefore("the all out button this")),
        // "right" alone is mostly a direction; only "not right" says something.
        "right" if !words.get(i + 1).is_some_and(|n| listed("now away here side", &n.norm)) => {
            (true, Rule::OnlyNegated)
        }
        _ if listed(ONLY_NEGATED, w) => (true, Rule::OnlyNegated),
        _ if listed(POSITIVE, w) || inflected(DE_POSITIVE, w) => (true, Rule::Plain),
        _ if listed(NEGATIVE, w) || inflected(DE_NEGATIVE, w) => (false, Rule::Plain),
        _ if listed(DE_VERBS_POSITIVE, w) => (true, Rule::Verb),
        _ if listed(DE_VERBS_NEGATIVE, w) => (false, Rule::Verb),
        _ => return None,
    };
    Some(Term { len: 1, positive, rule })
}

// ---- negation --------------------------------------------------------------

const NEGATORS: &str = "not no never hardly barely without cannot nothing dont doesnt isnt cant didnt arent wasnt wont \
    nicht kein keine keinen keinem keiner keines nie niemals ohne nichts";
/// Words that may stand between a negator and the term it negates.
const BETWEEN: &str = "very really so that quite a an the too particularly especially as all at even look looks feel \
    feels seem seems sound sounds be being been have has any much more longer yet entirely completely totally \
    sehr so besonders wirklich ganz gar ein eine einen richtig mehr sonderlich allzu überhaupt";
/// Allowed only behind an opinion verb: "I don't think this is good".
const PRONOUNS: &str = "this that it is are was these those es das dies ist";
const OPINION: &str = "think find believe consider finde glaube";
/// "no good" and "no longer works" are negations; "no this is good" is not.
const AFTER_NO: &str = "longer real very";
/// "shouldn't be slow" is a demand, not praise for being fast.
const DEMAND: &str = "should must may shall soll sollte sollten darf dürfen muss müssen";
/// Words between a German verb and its "nicht".
const BEFORE_NICHT: &str = "mir uns mich dir das es so wirklich gar überhaupt ganz hier ja halt eben noch richtig \
    irgendwie leider auch da dann aber";

fn is_negator(w: &str) -> bool {
    w.ends_with("n't") || listed(NEGATORS, w)
}

struct Negation {
    at: usize,
    demand: bool,
}

/// A negator in front of word `i`, within the same clause.
fn negation_before(words: &[Word], i: usize) -> Option<Negation> {
    let (mut pronoun, mut opinion) = (false, false);
    for j in (i.saturating_sub(5)..i).rev() {
        let w = words[j].norm.as_str();
        if words[j].clause != words[i].clause {
            return None;
        }
        if is_negator(w) {
            if w == "no" && !words[j + 1..i].iter().all(|x| listed(AFTER_NO, &x.norm)) {
                return None;
            }
            if pronoun && !opinion && !matches!(w, "nothing" | "nichts") {
                return None;
            }
            let outer = j.checked_sub(1).map(|k| words[k].norm.as_str());
            // "not without problems" cancels out.
            if matches!(w, "without" | "ohne") && matches!(outer, Some("not" | "nicht")) {
                return None;
            }
            let demand = w.starts_with("should") || w.starts_with("must") || outer.is_some_and(|o| listed(DEMAND, o));
            return Some(Negation { at: j, demand });
        }
        if listed(PRONOUNS, w) && !listed(BETWEEN, w) {
            pronoun = true;
        } else if listed(OPINION, w) {
            opinion = true;
        } else if !listed(BETWEEN, w) && !listed(AFTER_NO, w) {
            return None;
        }
    }
    None
}

/// The "nicht" that belongs to the German verb ending before word `from`.
fn negation_after(words: &[Word], verb: usize, from: usize) -> Option<usize> {
    let clause = words[verb].clause;
    let negates = |w: &str| matches!(w, "nicht" | "nie" | "niemals" | "nichts") || w.starts_with("kein");
    let mut direct = true;
    for k in from..words.len().min(from + 6) {
        let w = words[k].norm.as_str();
        if words[k].clause != clause {
            return None;
        }
        if negates(w) {
            let last = words.get(k + 1).is_none_or(|n| n.clause != clause);
            if (direct || last) && words[k - 1].norm != "oder" {
                return Some(k);
            }
            return None;
        }
        direct &= listed(BEFORE_NICHT, w);
    }
    None
}

/// Is the first word after `k`, skipping fillers, itself a term?
fn term_follows(words: &[Word], k: usize) -> bool {
    let clause = words[k].clause;
    (k + 1..words.len().min(k + 4))
        .take_while(|&j| words[j].clause == clause)
        .find_map(|j| match term_at(words, j) {
            Some(t) if t.rule != Rule::OnlyNegated => Some(true),
            _ => (!listed(BETWEEN, &words[j].norm)).then_some(false),
        })
        .unwrap_or(false)
}

/// First word, last word and polarity of the statement around a term, or
/// `None` if the term does not count here.
fn judge(words: &[Word], i: usize, term: &Term) -> Option<(usize, usize, bool)> {
    let last = i + term.len - 1;
    let negation = negation_before(words, i);
    let prev = i.checked_sub(1).map(|j| words[j].norm.as_str());
    let next = words.get(last + 1).map(|w| w.norm.as_str());
    // "super annoying", "nicht richtig gut": the word only strengthens the next.
    if matches!(words[i].norm.as_str(), "super" | "richtig") && term_follows(words, i) {
        return None;
    }
    match term.rule {
        Rule::NotBefore(list) if next.is_some_and(|n| listed(list, n)) => return None,
        Rule::Like => {
            let subject = words[..i]
                .iter()
                .rev()
                .map(|w| w.norm.as_str())
                .find(|w| !is_negator(w) && !listed("do does did really also totally kind of kinda actually very much absolutely", w));
            let do_not = negation.as_ref().is_some_and(|n| {
                let w = words[n.at].norm.as_str();
                listed("don't doesn't didn't dont doesnt didnt", w)
                    || n.at.checked_sub(1).is_some_and(|k| listed("do does did", &words[k].norm))
            });
            if !matches!(subject, Some("i" | "we")) && !do_not {
                return None;
            }
        }
        Rule::Love => {
            let before = words[..i].iter().rev().map(|w| w.norm.as_str()).find(|w| !listed("really absolutely also", w));
            if before.is_some_and(|w| w == "would" || w.ends_with("'d")) {
                return None;
            }
        }
        Rule::Mag if !matches!(prev, Some("ich" | "wir")) && !matches!(next, Some("ich" | "wir")) => return None,
        _ => {}
    }
    if let Some(n) = negation {
        if n.demand {
            // Keeps a complaint a complaint; praise under a demand says nothing.
            return (!term.positive).then_some((n.at, last, false));
        }
        return Some((n.at, last, !term.positive));
    }
    if matches!(term.rule, Rule::Verb | Rule::Mag) {
        if let Some(k) = negation_after(words, i, last + 1) {
            // "funktioniert nicht gut": the adjective carries the statement.
            return (!term_follows(words, k)).then_some((i, k, !term.positive));
        }
    }
    (term.rule != Rule::OnlyNegated).then_some((i, last, term.positive))
}

// ---- cue lists -------------------------------------------------------------

/// Comma-separated phrases. `None` swallows words that would otherwise match.
const CUES: &[(Option<CueKind>, &str)] = &[
    (
        Some(CueKind::SelfCorrection),
        "actually,no actually,scrap that,no scrap that,strike that,or rather,never mind,nevermind,no wait,wait no,\
         i mean,on second thought,on second thoughts,let me rephrase,forget that,forget what i said,take that back,\
         eigentlich,doch nicht,oder doch,oder besser,oder eher,oder vielmehr,besser gesagt,nein doch,nein quatsch,\
         streich das,vergiss das,vergiss es,ich meine,doch lieber,moment mal",
    ),
    (
        Some(CueKind::Tentative),
        "maybe,perhaps,possibly,probably,what if,might,could be,not sure,not certain,i guess,i think,not really,don't really,doesn't really,didn't really,isn't really,\
         vielleicht,eventuell,evtl,möglicherweise,wahrscheinlich,was wenn,was wäre wenn,könnte,ich glaube,ich denke,\
         nicht sicher,nicht wirklich",
    ),
    (
        Some(CueKind::Emphasis),
        "extremely important,very important,really important,super important,important,extremely,really,must,never,\
         always,definitely,absolutely,crucial,essential,critical,at all costs,under no circumstances,\
         extrem wichtig,sehr wichtig,ganz wichtig,wichtig,extrem,wirklich,unbedingt,muss,müssen,niemals,nie,\
         auf jeden fall,auf keinen fall,keinesfalls,zwingend,entscheidend",
    ),
    (None, "not important,not that important,not so important,nicht wichtig,nicht so wichtig"),
];

const LEAD_INS: &str = "and but so also ok okay hm hmm und aber";
const QUESTION_ANYWHERE: &str = "why is,why does,why do,why are,why did,why can't,why not,how do,how does,how can,\
    how about,what about,what happens,can we,can you,could we,could you,i wonder,i'm wondering,the question is,\
    warum,wieso,weshalb,wie wäre,was ist mit,was passiert,kann man,können wir,kannst du,ich frage mich,die frage ist";
const QUESTION_AT_START: &str = "why,is this,is that,is it,is there,are these,are those,are there,does this,does that,\
    does it,do we,do you,should we,should this,should it,shouldn't this,shouldn't it,isn't this,isn't that,would it,\
    can i,what is,what's,where is,where do,who,which one,\
    ist das,ist es,ist hier,gibt es,geht das,kann das,muss das,soll das,sollte das,wo ist,wie,was ist";

#[cfg(test)]
mod tests {
    use super::*;

    fn lists(text: &str) -> (Vec<String>, Vec<String>) {
        let s = sentiment(text);
        (s.positive, s.negative)
    }

    #[track_caller]
    fn pos(text: &str, terms: &[&str]) {
        assert_eq!(lists(text), (terms.iter().map(|s| s.to_string()).collect(), vec![]), "{text}");
    }

    #[track_caller]
    fn neg(text: &str, terms: &[&str]) {
        assert_eq!(lists(text), (vec![], terms.iter().map(|s| s.to_string()).collect()), "{text}");
    }

    #[track_caller]
    fn none(text: &str) {
        assert_eq!(lists(text), (vec![], vec![]), "{text}");
    }

    #[track_caller]
    fn kinds(text: &str, expected: &[(CueKind, &str)]) {
        let got: Vec<_> = cues(text).into_iter().map(|c| (c.kind, c.phrase)).collect();
        let expected: Vec<_> = expected.iter().map(|(k, p)| (*k, p.to_string())).collect();
        assert_eq!(got, expected, "{text}");
    }

    #[test]
    fn labels_and_score() {
        let s = sentiment("The layout is great but the font is ugly and too small");
        assert_eq!((s.label.as_str(), s.score), ("mixed", -1));
        assert_eq!(s.positive, ["great"]);
        assert_eq!(s.negative, ["ugly", "too small"]);
        assert_eq!(sentiment("Good").label, "positive");
        assert_eq!(sentiment("bad").label, "negative");
        assert_eq!(sentiment("").label, "none");
        assert_eq!(sentiment("move this button to the left").label, "none");
    }

    #[test]
    fn english_negation() {
        neg("this is not good", &["not good"]);
        neg("it doesn't really look that good", &["doesn't really look that good"]);
        neg("Not very good.", &["Not very good"]);
        neg("I don't like this", &["don't like"]);
        neg("I don’t really like it", &["don’t really like"]);
        neg("i do not like the colors", &["not like"]);
        neg("that doesn't work", &["doesn't work"]);
        neg("the link is no longer working", &["no longer working"]);
        neg("this doesnt look right", &["doesnt look right"]);
        neg("it isn't clear", &["isn't clear"]);
        neg("I don't think this is good", &["don't think this is good"]);
        neg("this makes no sense", &["makes no sense"]);
        neg("that doesn't make sense", &["doesn't make sense"]);
        neg("no good", &["no good"]);
        pos("not bad at all", &["not bad"]);
        pos("no problem", &["no problem"]);
        pos("nothing is missing", &["nothing is missing"]);
        neg("nothing works", &["nothing works"]);
        neg("not without problems", &["problems"]);
    }

    #[test]
    fn negation_stops_at_clause_and_sentence() {
        pos("No, great", &["great"]);
        pos("no this is great", &["great"]);
        pos("I did not move it. Good", &["Good"]);
        pos("why not, looks good", &["good"]);
        pos("not only good", &["good"]);
    }

    #[test]
    fn demands_are_not_praise() {
        neg("this shouldn't be so slow", &["shouldn't be so slow"]);
        neg("it must not be broken", &["not be broken"]);
        neg("das darf nicht so langsam sein", &["nicht so langsam"]);
        none("it shouldn't be so easy to delete");
    }

    #[test]
    fn german() {
        neg("das ist nicht gut", &["nicht gut"]);
        neg("Das ist nicht so schön.", &["nicht so schön"]);
        neg("das gefällt mir nicht", &["gefällt mir nicht"]);
        neg("Gefällt mir gar nicht", &["Gefällt mir gar nicht"]);
        neg("mir gefällt die Farbe hier nicht", &["gefällt die Farbe hier nicht"]);
        neg("der Knopf funktioniert nicht", &["funktioniert nicht"]);
        neg("weil das nicht funktioniert", &["nicht funktioniert"]);
        neg("das funktioniert nicht gut", &["nicht gut"]);
        neg("ich mag das nicht", &["mag das nicht"]);
        neg("das macht keinen Sinn", &["keinen Sinn"]);
        neg("das ist nicht richtig", &["nicht richtig"]);
        neg("eine hässliche Überschrift", &["hässliche"]);
        neg("haesslich", &["haesslich"]);
        pos("nicht schlecht", &["nicht schlecht"]);
        pos("kein Problem", &["kein Problem"]);
        pos("das stört mich nicht", &["stört mich nicht"]);
        pos("sehr gutes Diagramm", &["gutes"]);
        pos("ich mag das", &["mag"]);
        none("das mag sein");
        pos("das passt, oder nicht", &["passt"]);
    }

    #[test]
    fn decomposed_umlauts_and_multibyte_text() {
        // "schön" with a combining diaeresis, as some macOS inputs produce it.
        pos("scho\u{308}n", &["scho\u{308}n"]);
        neg("🙂 „Größe“ ist zu groß 🙂", &["zu groß"]);
        neg("日本語 é ß — nicht gut…", &["nicht gut"]);
    }

    #[test]
    fn words_that_are_not_judgements() {
        none("it looks like a list");
        none("I would like a search field");
        none("I'd love to have a dark mode");
        none("it's like a meta level, something like that");
        none("move it to the right");
        none("not right now");
        none("click the clear button and clean up");
        none("how does this work");
        none("goodbye wellness breakfast");
        pos("I really like this", &["like"]);
        pos("love it", &["love"]);
    }

    #[test]
    fn intensifiers_are_not_counted_twice() {
        neg("super annoying", &["annoying"]);
        neg("das ist super langsam", &["langsam"]);
        pos("super", &["super"]);
        neg("nicht richtig gut", &["nicht richtig gut"]);
    }

    #[test]
    fn self_corrections() {
        use CueKind::*;
        kinds("make it blue actually green", &[(SelfCorrection, "actually")]);
        kinds("No, scrap that", &[(SelfCorrection, "No, scrap that")]);
        kinds("red or rather orange", &[(SelfCorrection, "or rather")]);
        kinds("never mind", &[(SelfCorrection, "never mind")]);
        kinds("Eigentlich doch nicht", &[(SelfCorrection, "Eigentlich"), (SelfCorrection, "doch nicht")]);
    }

    #[test]
    fn tentative_and_emphasis() {
        use CueKind::*;
        kinds("maybe what if we move it", &[(Tentative, "maybe"), (Tentative, "what if")]);
        kinds("vielleicht größer", &[(Tentative, "vielleicht")]);
        kinds(
            "this is extremely important you really must",
            &[(Emphasis, "extremely important"), (Emphasis, "really"), (Emphasis, "must")],
        );
        kinds("wirklich unbedingt", &[(Emphasis, "wirklich"), (Emphasis, "unbedingt")]);
        kinds("not really", &[(Tentative, "not really")]);
        kinds("I don’t really know", &[(Tentative, "don’t really")]);
        kinds("that is not important", &[]);
    }

    #[test]
    fn cue_words_need_boundaries() {
        kinds("mustard reallyreally maybelline neverending factually", &[]);
        kinds("Müsli schwimmt", &[]);
    }

    #[test]
    fn questions() {
        use CueKind::*;
        kinds("why is this grey", &[(Question, "why is")]);
        kinds("and is this clickable", &[(Question, "is this")]);
        kinds("the header can we make it smaller", &[(Question, "can we")]);
        kinds("warum ist das so", &[(Question, "warum")]);
        kinds("Blue? Or green?", &[(Question, "?"), (Question, "?")]);
        kinds("Why does it jump?", &[(Question, "Why does")]);
        kinds("the way it is this works", &[]);
        kinds("what I want is a list", &[]);
    }
}
