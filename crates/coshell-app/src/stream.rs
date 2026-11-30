//! One stream: the terminal's command blocks and the conversation, in the order they happened.
//!
//! Every command a tab sees start gets a number (`blocks::Meta::seq`); every piece of the
//! conversation remembers the number the next command would get when it was said (its
//! anchor). That is enough to put the talk between the right blocks.

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Item {
    /// Index into the visible blocks.
    Block(usize),
    /// Index into the conversation's pieces.
    Piece(usize),
}

/// The order to draw in. `block_seqs[i]` is the number of the command visible block `i` was
/// matched to; `anchors[j]` the anchor of piece `j`, in the order they were said. Talk older
/// than everything on screen (or than the last clearing, `cleared`) is left out; the rest sits
/// before the first block that came after it.
pub fn order(block_seqs: &[Option<u64>], anchors: &[u64], cleared: u64) -> Vec<Item> {
    let floor = cleared.max(block_seqs.iter().flatten().copied().min().unwrap_or(0));
    let mut pieces = anchors.iter().copied().enumerate().filter(|(_, a)| *a >= floor).peekable();
    let mut out = Vec::with_capacity(block_seqs.len() + anchors.len());
    for (i, seq) in block_seqs.iter().enumerate() {
        if let Some(s) = seq {
            while let Some((j, _)) = pieces.next_if(|(_, a)| a <= s) {
                out.push(Item::Piece(j));
            }
        }
        out.push(Item::Block(i));
    }
    out.extend(pieces.map(|(j, _)| Item::Piece(j)));
    out
}

#[cfg(test)]
mod tests {
    use super::Item::{Block as B, Piece as P};
    use super::order;

    #[test]
    fn pieces_sit_before_the_first_later_block() {
        // ls (0), a question (anchor 1), ls again (1): the talk is between the two.
        assert_eq!(order(&[Some(0), Some(1)], &[1], 0), [B(0), P(0), B(1)]);
    }

    #[test]
    fn pieces_after_the_last_block_go_last_in_order() {
        assert_eq!(order(&[Some(0)], &[1, 1], 0), [B(0), P(0), P(1)]);
    }

    #[test]
    fn scrolled_out_talk_is_dropped_but_the_floor_block_keeps_its_own() {
        assert_eq!(order(&[Some(5), Some(6)], &[3, 5, 6], 0), [P(1), B(0), P(2), B(1)]);
    }

    #[test]
    fn unmatched_blocks_stay_put_and_do_not_set_the_floor() {
        assert_eq!(order(&[None, Some(2)], &[2, 3], 0), [B(0), P(0), B(1), P(1)]);
    }

    #[test]
    fn with_no_blocks_everything_since_the_clear_shows() {
        assert_eq!(order(&[], &[2, 4, 5], 4), [P(1), P(2)]);
        assert_eq!(order(&[], &[0, 1], 0), [P(0), P(1)]);
    }
}
