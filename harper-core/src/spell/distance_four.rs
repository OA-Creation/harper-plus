use fst::Automaton;

/// The edit distance that this automaton accepts.
pub const DISTANCE: u8 = 4;

const MAX: usize = DISTANCE as usize;
const TOO_FAR: u8 = DISTANCE + 1;
/// Cells further than [`MAX`] from the diagonal are always too far.
type Row = [u8; 2 * MAX + 1];

/// Accepts the words within [`DISTANCE`] of a query, where swapping two neighbors counts as one edit.
///
/// Finds the same words as a [`LevenshteinAutomatonBuilder`](levenshtein_automata::LevenshteinAutomatonBuilder)
/// of this distance. That one precomputes tables of about 40 MB, which takes most of a second. Few
/// words need this distance, so this computes what each of them needs.
pub struct DistanceFour<'a>(pub &'a [char]);

/// `None` once no longer word can match.
pub type State = Option<Progress>;

#[derive(Clone, Copy)]
pub struct Progress {
    /// How many characters were read.
    read: usize,
    /// The distances between what was read and `query[..read + i - MAX]`, for each index `i`.
    row: Row,
    /// The row before `row`, and the character that led from it to `row`.
    previous: (Row, char),
    /// The bits of a character of which `missing` bytes did not arrive yet.
    partial: u32,
    missing: u8,
}

impl DistanceFour<'_> {
    pub fn distance(&self, state: &State) -> Option<u8> {
        let state = state.as_ref()?;
        let cell = (self.0.len() + MAX).checked_sub(state.read)?;
        let distance = *state.row.get(cell)?;
        (distance <= DISTANCE).then_some(distance)
    }

    fn read_char(&self, state: &Progress, c: char) -> State {
        let read = state.read + 1;
        let before = &state.row;
        let mut row = [TOO_FAR; 2 * MAX + 1];
        for i in 0..row.len() {
            let Some(len) = (read + i).checked_sub(MAX) else {
                continue;
            };
            if len > self.0.len() {
                break;
            }
            let mut distance = TOO_FAR;
            if let Some(above) = before.get(i + 1) {
                distance = distance.min(above + 1);
            }
            if len > 0 {
                let expected = self.0[len - 1];
                distance = distance.min(before[i] + u8::from(expected != c));
                if i > 0 {
                    distance = distance.min(row[i - 1] + 1);
                }
                let (previous_row, previous_char) = &state.previous;
                if read > 1 && len > 1 && expected == *previous_char && self.0[len - 2] == c {
                    distance = distance.min(previous_row[i] + 1);
                }
            }
            row[i] = distance;
        }
        row.iter().any(|d| *d <= DISTANCE).then_some(Progress {
            read,
            row,
            previous: (*before, c),
            partial: 0,
            missing: 0,
        })
    }
}

impl Automaton for DistanceFour<'_> {
    type State = State;

    fn start(&self) -> State {
        let mut row = [TOO_FAR; 2 * MAX + 1];
        for (len, cell) in row[MAX..].iter_mut().enumerate() {
            *cell = len as u8;
        }
        Some(Progress {
            read: 0,
            row,
            previous: (row, '\0'),
            partial: 0,
            missing: 0,
        })
    }

    fn is_match(&self, state: &State) -> bool {
        self.distance(state).is_some()
    }

    fn can_match(&self, state: &State) -> bool {
        state.is_some()
    }

    fn accept(&self, state: &State, byte: u8) -> State {
        let state = state.as_ref()?;
        let (partial, missing) = match byte {
            0x00..=0x7f => (byte.into(), 0),
            0x80..=0xbf => (
                state.partial << 6 | u32::from(byte & 0x3f),
                state.missing.checked_sub(1)?,
            ),
            0xc0..=0xdf => ((byte & 0x1f).into(), 1),
            0xe0..=0xef => ((byte & 0x0f).into(), 2),
            0xf0..=0xff => ((byte & 0x07).into(), 3),
        };
        if missing == 0 {
            self.read_char(state, char::from_u32(partial)?)
        } else {
            Some(Progress {
                partial,
                missing,
                ..*state
            })
        }
    }
}

#[cfg(test)]
mod tests {
    use fst::{IntoStreamer, Map, Streamer};
    use levenshtein_automata::LevenshteinAutomatonBuilder;

    use super::{DISTANCE, DistanceFour};
    use crate::spell::{Dictionary, MutableDictionary};

    #[test]
    fn finds_the_same_words_as_the_precomputed_automaton() {
        let dictionary = MutableDictionary::curated();
        let mut words: Vec<String> = dictionary
            .words_iter()
            .map(|word| word.iter().collect())
            .collect();
        words.extend(["中文字", "a中b", "é", "😀 ok", ""].map(str::to_owned));
        words.sort_unstable();
        words.dedup();
        let map = Map::from_iter(words.iter().zip(0..)).unwrap();
        let builder = LevenshteinAutomatonBuilder::new(DISTANCE, true);

        let misspelled = include_str!("../../benches/misspelled_words/mixed.md").lines();
        let queries = [
            "",
            "a",
            "ba",
            "abab",
            "tthe",
            "Xiaohongshu",
            "zhangjiagang",
            "guangzhou",
            "kubectl",
            "naïveté",
            "中文子",
            "b中",
            "😀ok",
            "don't",
            "zzzzzzzzzzzz",
            "internationalizationaly",
            "pneumonoultramicroscopicsilicovolcanoconiosisesabcdefghijk",
        ];
        for query in queries.into_iter().chain(misspelled.step_by(10)) {
            let dfa = builder.build_dfa(query);
            let mut expected = Vec::new();
            let mut stream = map.search_with_state(&dfa).into_stream();
            while let Some((_, word, state)) = stream.next() {
                expected.push((word, dfa.distance(state).to_u8()));
            }

            let chars: Vec<char> = query.chars().collect();
            let automaton = DistanceFour(&chars);
            let mut found = Vec::new();
            let mut stream = map.search_with_state(&automaton).into_stream();
            while let Some((_, word, state)) = stream.next() {
                found.push((word, automaton.distance(&state).unwrap()));
            }
            assert!(found == expected, "{query}");
        }
    }
}
