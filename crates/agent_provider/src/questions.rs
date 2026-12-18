//! A request of the program's that asks the person several questions at once, answered one
//! question at a time (review of PR #232, finding 12). Both agents may ask more than one in a
//! request and take every answer in one reply; the panel shows one question at a time. So the
//! protocol keeps the request here: each question is asked in turn, with an identity of its own
//! (the request's id and its place, kept apart, never joined into one string and split again)
//! and its place ("2 of 3"), and the reply goes once the last is answered.

use crate::{Answer, InteractionId, Question};

pub(crate) struct Questions {
    /// Each question, with the key its program's reply names it by.
    asked: Vec<(String, Question)>,
    /// What the person chose for each so far: the labels of the options they picked, then
    /// their own words; empty when they skipped it ([`Question::chosen`]).
    chosen: Vec<Vec<String>>,
}

/// What an answer did.
#[derive(Debug, PartialEq, Eq)]
pub(crate) enum Step<'a> {
    /// It was not for the question waiting, or not an answer it takes: nothing changed.
    Refused,
    /// The next question waits.
    Next(&'a Question),
    /// Every question is answered: the reply can go.
    Done,
}

impl Questions {
    /// `asked` holds each question with its program's key; their identities are made here.
    pub fn new(request: &str, asked: Vec<(String, Question)>) -> Option<Self> {
        if asked.is_empty() {
            return None;
        }
        let count = asked.len();
        let asked = asked
            .into_iter()
            .enumerate()
            .map(|(at, (key, mut question))| {
                question.id = InteractionId::of_program(request, at);
                question.place = (count > 1).then_some((at + 1, count));
                (key, question)
            })
            .collect();
        Some(Self {
            asked,
            chosen: Vec::new(),
        })
    }

    /// The question waiting on the person.
    pub fn current(&self) -> Option<&Question> {
        self.asked
            .get(self.chosen.len())
            .map(|(_, question)| question)
    }

    /// The person answers question `id`: taken only if it is the one waiting and the answer is
    /// one it takes ([`Question::chosen`]).
    pub fn answer(&mut self, id: &InteractionId, answer: &Answer) -> Step<'_> {
        let Some((_, question)) = self.asked.get(self.chosen.len()) else {
            return Step::Refused;
        };
        if !question.id.same_request(id) {
            return Step::Refused;
        }
        let Some(chosen) = question.chosen(answer) else {
            return Step::Refused;
        };
        self.chosen.push(chosen);
        match self.current() {
            Some(next) => Step::Next(next),
            None => Step::Done,
        }
    }

    /// Each question's program key, its prompt and what was chosen (empty when skipped), once
    /// all are answered.
    pub fn answers(&self) -> Vec<(&str, &str, &[String])> {
        self.asked
            .iter()
            .zip(&self.chosen)
            .map(|((key, question), chosen)| {
                (key.as_str(), question.prompt.as_str(), chosen.as_slice())
            })
            .collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{AnswerShape, QuestionOption};

    fn question(prompt: &str) -> Question {
        Question {
            id: InteractionId::of_program("", 0),
            header: None,
            prompt: prompt.to_owned(),
            options: vec![
                QuestionOption {
                    label: "yes".to_owned(),
                    detail: None,
                },
                QuestionOption {
                    label: "no".to_owned(),
                    detail: None,
                },
            ],
            shape: AnswerShape {
                words: false,
                several: false,
            },
            place: None,
        }
    }

    #[test]
    fn every_question_is_asked_and_answered_in_turn() {
        let mut questions = Questions::new(
            "r#1",
            vec![
                ("a".to_owned(), question("First?")),
                ("b".to_owned(), question("Second?")),
            ],
        )
        .unwrap();
        let first = questions.current().unwrap().clone();
        assert_eq!(
            first.id,
            InteractionId::of_program("r#1", 0),
            "a '#' is kept"
        );
        assert_eq!(first.place, Some((1, 2)));
        let Step::Next(next) = questions.answer(&first.id, &Answer::Option(1)) else {
            panic!()
        };
        let next = next.clone();
        assert_eq!((next.id.index, next.place), (1, Some((2, 2))));
        assert_eq!(questions.answer(&next.id, &Answer::Skip), Step::Done);
        assert_eq!(
            questions.answers(),
            [
                ("a", "First?", &["no".to_owned()][..]),
                ("b", "Second?", &[][..])
            ]
        );
    }

    /// Round 2, finding 14: an answer for a question that is not the one waiting, or of a
    /// shape it does not take, changes nothing.
    #[test]
    fn an_answer_is_taken_only_for_the_question_waiting_and_as_it_takes_one() {
        let mut questions =
            Questions::new("r1", vec![("a".to_owned(), question("First?"))]).unwrap();
        let waiting = questions.current().unwrap().id.clone();
        let other = InteractionId::of_program("r1", 1);
        assert_eq!(questions.answer(&other, &Answer::Option(0)), Step::Refused);
        assert_eq!(
            questions.answer(&waiting, &Answer::Option(7)),
            Step::Refused
        );
        assert_eq!(
            questions.answer(&waiting, &Answer::Text("maybe".to_owned())),
            Step::Refused,
            "it takes no words"
        );
        assert_eq!(questions.answer(&waiting, &Answer::Option(0)), Step::Done);
    }

    /// A question that takes several is answered with every option picked, in the order of
    /// its options, then the person's words where it takes them; never with one option, an
    /// option twice, words it does not take, or nothing.
    #[test]
    fn a_question_that_takes_several_is_answered_with_all_picked() {
        let several = |words| Question {
            options: ["red", "green", "blue"]
                .map(|label| QuestionOption {
                    label: label.to_owned(),
                    detail: None,
                })
                .to_vec(),
            shape: AnswerShape {
                words,
                several: true,
            },
            ..question("Which?")
        };
        let picked = |picked: &[usize], words: Option<&str>| Answer::Options {
            picked: picked.to_vec(),
            words: words.map(str::to_owned),
        };
        let asked = several(true);
        assert_eq!(
            asked.chosen(&picked(&[2, 0], Some("teal"))),
            Some(vec!["red".to_owned(), "blue".to_owned(), "teal".to_owned()])
        );
        assert_eq!(
            asked.chosen(&picked(&[], Some("teal"))),
            Some(vec!["teal".to_owned()])
        );
        assert_eq!(asked.chosen(&Answer::Skip), Some(Vec::new()));
        for refused in [
            picked(&[], None),
            picked(&[], Some("  ")),
            picked(&[1, 1], None),
            picked(&[3], None),
            Answer::Option(0),
            Answer::Text("teal".to_owned()),
        ] {
            assert_eq!(asked.chosen(&refused), None, "{refused:?}");
        }
        assert_eq!(
            several(false).chosen(&picked(&[0], Some("teal"))),
            None,
            "no words"
        );
        assert_eq!(
            question("One?").chosen(&picked(&[0], None)),
            None,
            "a question that takes one"
        );
    }
}
