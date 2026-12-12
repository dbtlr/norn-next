//! Wikilink markup for one document: how many, in which form, and how many of
//! them name nothing.

use crate::layout::Placed;
use crate::profile::LinkDensity;
use crate::rng::Rng;
use crate::words::TAILS;

/// The links one document carries.
pub struct Links {
    /// Rendered markup, one entry per link.
    pub markup: Vec<String>,
    /// How many of them name a target that does not exist.
    pub dangling: usize,
    /// Whether this document gathers its links into a trailing list rather
    /// than placing them inline.
    pub trailing_list: bool,
}

/// Draw a document's links against `density`, targeting `plan` and never
/// itself. `index` is the document's own position in the plan; it also seeds
/// the names of the dangling targets, so no two documents invent the same
/// missing document by accident.
pub fn draw(rng: &mut Rng, density: &LinkDensity, plan: &[Placed], index: usize) -> Links {
    let count = rng
        .range(density.mean_per_doc * 2 + 1)
        .min(density.max_per_doc);
    let trailing_list = rng.per_mille(density.trailing_list_per_mille);

    let mut markup = Vec::with_capacity(count);
    let mut dangling = 0;
    for slot in 0..count {
        // Every link draws the same three times, in the same order, whether or
        // not it resolves. A dangling link that is always a bare stem would be
        // a structurally distinct shape, and the path-qualified and aliased
        // spellings are exactly the resolution paths worth exercising against
        // a target that is not there.
        let missing = plan.len() < 2 || rng.per_mille(density.dangling_per_mille);
        let path_qualified = rng.per_mille(density.path_qualified_per_mille);
        let aliased = rng.per_mille(density.aliased_per_mille);

        let name = if missing {
            dangling += 1;
            let stem = format!("absent-{index:05}-{slot}");
            match (path_qualified, plan.is_empty()) {
                // A missing target is more useful when it names a real
                // directory: the folder exists, the document in it does not.
                (true, false) => match plan[rng.range(plan.len())].link_path.rsplit_once('/') {
                    Some((dir, _)) => format!("{dir}/{stem}"),
                    None => stem,
                },
                _ => stem,
            }
        } else {
            let mut target = rng.range(plan.len());
            if target == index {
                target = (target + 1) % plan.len();
            }
            let target = &plan[target];
            if path_qualified {
                target.link_path.clone()
            } else {
                target.stem.clone()
            }
        };

        if aliased {
            let display = rng.pick(TAILS);
            markup.push(format!("[[{name}|{display}]]"));
        } else {
            markup.push(format!("[[{name}]]"));
        }
    }

    Links {
        markup,
        dangling,
        trailing_list,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::layout;
    use crate::profile::Profile;

    fn sample_plan() -> Vec<Placed> {
        let profile = Profile::by_name("small").expect("small profile");
        let dirs = layout::directories(&profile.dirs);
        let mut rng = Rng::new(2);
        layout::plan(&mut rng, &profile, &dirs)
    }

    #[test]
    fn links_never_self_link_and_respect_cap() {
        let plan = sample_plan();
        let density = Profile::by_name("small").expect("small profile").links;
        let mut rng = Rng::new(19);
        for index in 0..plan.len() {
            let links = draw(&mut rng, &density, &plan, index);
            let own_path = format!("[[{}]]", plan[index].link_path);
            for link in &links.markup {
                assert_ne!(link, &own_path, "a document linked its own path");
            }
        }

        let capped = LinkDensity {
            mean_per_doc: 40,
            max_per_doc: 5,
            dangling_per_mille: 0,
            path_qualified_per_mille: 0,
            aliased_per_mille: 0,
            trailing_list_per_mille: 0,
        };
        let mut rng = Rng::new(23);
        for index in 0..64 {
            assert!(draw(&mut rng, &capped, &plan, index).markup.len() <= 5);
        }
    }

    #[test]
    fn dangling_per_mille_controls_dangling_share_and_preserves_link_forms() {
        let plan = sample_plan();
        let all_dangling = LinkDensity {
            mean_per_doc: 8,
            max_per_doc: 16,
            dangling_per_mille: 1000,
            path_qualified_per_mille: 500,
            aliased_per_mille: 500,
            trailing_list_per_mille: 0,
        };
        let mut rng = Rng::new(37);
        let (mut path_qualified, mut aliased, mut bare, mut total, mut dangling) = (0, 0, 0, 0, 0);
        for index in 0..200 {
            let links = draw(&mut rng, &all_dangling, &plan, index);
            dangling += links.dangling;
            for link in links.markup {
                assert!(link.contains("absent-"), "expected a dangling link: {link}");
                total += 1;
                if link.contains('/') {
                    path_qualified += 1;
                }
                if link.contains('|') {
                    aliased += 1;
                }
                if !link.contains('/') && !link.contains('|') {
                    bare += 1;
                }
            }
        }
        assert!(total > 100);
        assert_eq!(total, dangling);
        assert!(path_qualified > 0 && aliased > 0 && bare > 0);

        let no_dangling = LinkDensity {
            dangling_per_mille: 0,
            ..all_dangling
        };
        let mut rng = Rng::new(31);
        for index in 0..64 {
            assert_eq!(draw(&mut rng, &no_dangling, &plan, index).dangling, 0);
        }
    }
}
