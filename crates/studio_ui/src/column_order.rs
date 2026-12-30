//! Which columns a grid shows and in what order: one rule for the Data table's layout and a
//! stored question's arrangement (spec 063). Both keep the same two lists over column keys,
//! `order` (empty is the order read) and `hidden`, and both move, hide and show columns by the
//! same steps; they differ only in what is pinned and what must stay shown.
//!
//! `all` is every column key that can move, in the order read. A table's pinned key column is
//! not in it.

/// `all` in the order `order` puts it: the keys `order` names that `all` has, then the others
/// in the order read (so a column added since appears at the end). Hidden ones included.
pub fn arranged(all: &[String], order: &[String]) -> Vec<String> {
    let mut keys: Vec<String> = Vec::with_capacity(all.len());
    for key in order {
        if all.contains(key) && !keys.contains(key) {
            keys.push(key.clone());
        }
    }
    for key in all {
        if !keys.contains(key) {
            keys.push(key.clone());
        }
    }
    keys
}

/// Shows a hidden column or hides a shown one.
pub fn toggle(hidden: &mut Vec<String>, key: &str) {
    match hidden.iter().position(|hidden| hidden == key) {
        Some(index) => {
            hidden.remove(index);
        }
        None => hidden.push(key.to_owned()),
    }
}

/// Puts `key` in `target`'s place: after it when moving right, before it when moving left. An
/// order that is the order read is saved as none.
pub fn move_onto(order: &mut Vec<String>, all: &[String], key: &str, target: &str) {
    let mut keys = arranged(all, order);
    let (Some(from), Some(to)) = (
        keys.iter().position(|k| k == key),
        keys.iter().position(|k| k == target),
    ) else {
        return;
    };
    if from == to {
        return;
    }
    let moved = keys.remove(from);
    keys.insert(to, moved);
    *order = if keys.as_slice() == all {
        Vec::new()
    } else {
        keys
    };
}

/// Moves a shown column `step` places among the shown ones.
pub fn step(order: &mut Vec<String>, hidden: &[String], all: &[String], key: &str, step: isize) {
    let shown: Vec<String> = arranged(all, order)
        .into_iter()
        .filter(|k| !hidden.contains(k))
        .collect();
    let Some(from) = shown.iter().position(|k| k == key) else {
        return;
    };
    let to = from as isize + step;
    if to < 0 || to as usize >= shown.len() {
        return;
    }
    move_onto(order, all, key, &shown[to as usize]);
}

#[cfg(test)]
mod tests {
    use super::*;

    fn keys(names: &[&str]) -> Vec<String> {
        names.iter().map(|name| (*name).to_owned()).collect()
    }

    #[test]
    fn a_column_moves_among_the_shown_ones_and_the_read_order_is_no_order() {
        let all = keys(&["a", "b", "c", "d"]);
        let mut order = Vec::new();
        let hidden = keys(&["b"]);
        // Past the hidden one: a goes after c.
        step(&mut order, &hidden, &all, "a", 1);
        assert_eq!(order, keys(&["b", "c", "a", "d"]));
        step(&mut order, &hidden, &all, "a", -1);
        assert_eq!(order, keys(&["b", "a", "c", "d"]), "among the shown ones");
        step(&mut order, &hidden, &all, "a", -1);
        assert_eq!(
            order,
            keys(&["b", "a", "c", "d"]),
            "the first shown cannot go earlier"
        );
        step(&mut order, &hidden, &all, "b", 1);
        assert_eq!(
            order,
            keys(&["b", "a", "c", "d"]),
            "a hidden column does not move"
        );
        let mut order = Vec::new();
        step(&mut order, &[], &all, "a", 1);
        assert_eq!(order, keys(&["b", "a", "c", "d"]));
        step(&mut order, &[], &all, "a", -1);
        assert!(order.is_empty(), "back in the order read: no order");
    }

    #[test]
    fn a_name_the_answer_lacks_is_skipped_and_a_new_column_goes_last() {
        let all = keys(&["a", "b", "c"]);
        assert_eq!(
            arranged(&all, &keys(&["c", "gone", "a"])),
            keys(&["c", "a", "b"])
        );
    }

    #[test]
    fn toggling_twice_shows_the_column_again() {
        let mut hidden = Vec::new();
        toggle(&mut hidden, "a");
        assert_eq!(hidden, keys(&["a"]));
        toggle(&mut hidden, "a");
        assert!(hidden.is_empty());
    }

    #[test]
    fn dropping_a_column_on_another_puts_it_there() {
        let all = keys(&["a", "b", "c"]);
        let mut order = Vec::new();
        move_onto(&mut order, &all, "c", "a");
        assert_eq!(order, keys(&["c", "a", "b"]));
        move_onto(&mut order, &all, "a", "a");
        assert_eq!(order, keys(&["c", "a", "b"]));
    }
}
