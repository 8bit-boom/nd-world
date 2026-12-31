//! Pass 2b (docs/WORKBENCH_PRIMARY.md): what a question card does with the entries that were read before asking. A question they already answer is left
//! out, and when the model's own questions are unusable the server writes some about those entries, without the model.
use super::ask::{Ask, Opt, Question};
use super::entity_ideas::{same_word, words};
use serde_json::json;

/// The most entries a server-written card asks about
const ASKED_ABOUT: usize = 2;

/// (language, header, question, options, header, question, the line above such a card)
type Words = (&'static str, &'static str, &'static str, [&'static str; 4], &'static str, &'static str, &'static str);

const WORDS: [Words; 7] = [
    ("en", "Connection", "How is it connected to {}?", ["Ally or friend", "Rival or enemy", "One works for the other", "Family or old ties"], "Focus", "Which should it follow most?",
        "The AI's own questions could not be used, so these are about the entries read:"),
    ("ru", "Связь", "Какая связь с «{}»?", ["Союзник или друг", "Соперник или враг", "Один работает на другого", "Родня или давние узы"], "Опора", "На что опираться в первую очередь?",
        "Вопросы модели использовать не удалось, поэтому вот вопросы о прочитанных записях:"),
    ("de", "Verbindung", "Wie ist es mit {} verbunden?", ["Verbündet oder befreundet", "Rivalen oder Feinde", "Eines arbeitet für das andere", "Familie oder alte Bande"], "Schwerpunkt", "Woran soll es sich am meisten halten?",
        "Die Fragen der KI waren nicht brauchbar, daher Fragen zu den gelesenen Einträgen:"),
    ("es", "Conexión", "¿Qué relación tiene con {}?", ["Aliado o amigo", "Rival o enemigo", "Uno trabaja para el otro", "Familia o viejos lazos"], "Eje", "¿Cuál debe seguir más de cerca?",
        "Las preguntas de la IA no se pudieron usar, así que estas son sobre las entradas leídas:"),
    ("fr", "Lien", "Quel est son lien avec {} ?", ["Allié ou ami", "Rival ou ennemi", "L’un travaille pour l’autre", "Famille ou vieux liens"], "Priorité", "Laquelle doit-il suivre avant tout ?",
        "Les questions de l’IA étaient inutilisables, voici donc des questions sur les fiches lues :"),
    ("ja", "つながり", "{}とはどんな関係ですか？", ["味方や友人", "ライバルや敵", "どちらかがもう一方のために働く", "家族や古い縁"], "重視", "どれを最も重視しますか？",
        "AIの質問が使えなかったため、読んだ項目についての質問です："),
    ("zh", "关系", "它与{}是什么关系？", ["盟友或朋友", "对手或敌人", "一方为另一方效力", "亲属或旧交"], "侧重", "应当主要依据哪一个？",
        "无法使用 AI 的问题，因此以下是关于所读条目的问题："),
];

fn words_of(code: &str) -> &'static Words {
    let code = if code == "zh-TW" { "zh" } else { code };
    WORDS.iter().find(|w| w.0 == code).unwrap_or(&WORDS[0])
}

pub(super) fn preface(code: &str) -> &'static str {
    words_of(code).6
}

/// Is `phrase` said in `text` (word for word, endings allowed)?
fn said(text: &[String], phrase: &str) -> bool {
    let p = words(phrase);
    !p.is_empty() && p.len() <= text.len() && text.windows(p.len()).any(|w| w.iter().zip(&p).all(|(a, b)| same_word(a, b)))
}

/// Leave out a single-choice question about a read entry whose recommended option that entry already states. Strict: the option is two words or at least
/// five letters, so "yes" or "old" proves nothing. What was left out is listed with the entry it came from.
pub(super) fn drop_stated(mut ask: Ask, entries: &[(String, String)]) -> Ask {
    let read: Vec<(&String, Vec<String>)> = entries.iter().map(|(name, text)| (name, words(text))).collect();
    let mut kept = vec![];
    for q in std::mem::take(&mut ask.questions) {
        let asked = words(&q.question);
        let found = q.options.iter().find(|o| o.recommended).filter(|_| !q.multi)
            .filter(|o| words(&o.label).len() > 1 || o.label.trim().chars().count() >= 5)
            .and_then(|o| read.iter().find(|(name, text)| said(&asked, name) && !said(&words(name), &o.label) && said(text, &o.label)).map(|(name, _)| (o.label.clone(), (*name).clone())));
        match found {
            Some((answer, source)) => ask.assumed_from_lore.push(json!({"question": q.question, "answer": answer, "source": source})),
            None => kept.push(q),
        }
    }
    ask.questions = kept;
    ask
}

fn question(id: usize, header: &str, text: String, options: Vec<String>) -> Question {
    let options = options.into_iter().enumerate().map(|(i, label)| Opt { label, recommended: i == 0, ..Default::default() }).collect();
    Question { id: format!("e{id}"), header: header.into(), question: text, options, ..Default::default() }
}

/// Questions about the entries read, written without the model. `linked`: the entries the thing asked about is connected to already.
pub(super) fn about(entries: &[(String, String)], linked: &[String], code: &str) -> Vec<Question> {
    let w = words_of(code);
    let mut out: Vec<Question> = entries.iter().filter(|(name, _)| !linked.contains(name)).take(ASKED_ABOUT).enumerate()
        .map(|(i, (name, _))| question(i + 1, w.1, w.2.replace("{}", name), w.3.iter().map(|o| o.to_string()).collect())).collect();
    if entries.len() > 1 {
        out.push(question(out.len() + 1, w.4, w.5.to_string(), entries.iter().take(4).map(|e| e.0.clone()).collect()));
    }
    out
}

/// The server's card when the model's questions are unusable: about the entries first, filled up to three with the general ones
pub(super) fn card(entries: &[(String, String)], linked: &[String], general: Option<Ask>, code: &str, seen: &[Ask]) -> Option<Ask> {
    let mut ask = super::ask::dedupe(Ask { questions: about(entries, linked, code), ..Default::default() }, seen).0;
    if ask.questions.is_empty() {
        return None;
    }
    ask.questions.truncate(3);
    let room = 3 - ask.questions.len();
    ask.questions.extend(general.map(|g| g.questions).unwrap_or_default().into_iter().take(room));
    Some(ask)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn entries() -> Vec<(String, String)> {
        vec![("Мара Восс".into(), "Name: Мара Восс\nОна служит Железной гильдии.".into()), ("Iron Guild".into(), "The Iron Guild rules the north gate.".into())]
    }

    #[test]
    fn a_question_an_entry_answers_is_dropped() {
        let q = |text: &str, label: &str| question(1, "h", text.into(), vec![label.into(), "Something else".into()]);
        let ask = Ask { questions: vec![q("What does the Iron Guild rule?", "the north gate"), q("Кому служит Мара Восс?", "Железной гильдии"), q("What does the Iron Guild want?", "Money"), q("Who rules it?", "the north gate")], ..Default::default() };
        let out = drop_stated(ask, &entries());
        assert_eq!(out.questions.iter().map(|q| q.question.as_str()).collect::<Vec<_>>(), ["What does the Iron Guild want?", "Who rules it?"]);
        assert_eq!(out.assumed_from_lore.len(), 2);
    }

    #[test]
    fn the_server_card_asks_about_the_entries_read() {
        let card = card(&entries(), &["Iron Guild".to_string()], None, "en", &[]).unwrap();
        assert_eq!(card.questions[0].question, "How is it connected to Мара Восс?");
        assert_eq!(card.questions[1].options.iter().map(|o| o.label.as_str()).collect::<Vec<_>>(), ["Мара Восс", "Iron Guild"]);
        assert_eq!(card.questions.len(), 2, "no connection question for what is connected already");
    }
}
