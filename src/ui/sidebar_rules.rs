use std::path::{Path, PathBuf};

use crate::core::config::SidebarGrouping;
use crate::ui::i18n::{L10nKey, t};

/// What a FOLDED workspace header shows in place of its fold affordance:
/// the group's unseen attention, counted. Every session sitting in an
/// ask/error/done state the user has not yet viewed contributes one to
/// the count — the number spans those states, it is not the count of the
/// highest — and the colour is the highest-priority state among them
/// (Waiting (ask) > Error > Done). `None` means no unseen attention: the
/// fold chevron keeps the slot and no dot of any kind is drawn — running
/// and idle never appear here.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) struct GroupBadge {
    pub(crate) status: crate::core::cli_agent::AgentStatus,
    pub(crate) count: usize,
}

pub(crate) fn group_badge(
    statuses: impl Iterator<Item = (Option<crate::core::cli_agent::AgentStatus>, usize)>,
) -> Option<GroupBadge> {
    use crate::core::cli_agent::AgentStatus::{Done, Error, Waiting};
    // Highest attention first. A tab may contain several panes, so its count
    // must be added in full even though it contributes only one colour.
    let rank = [Waiting, Error, Done];
    let mut counts = [0usize; 3];
    for (status, count) in statuses {
        let Some(status) = status else { continue };
        if let Some(i) = rank.iter().position(|r| *r == status) {
            counts[i] += count;
        }
    }
    for (i, &status) in rank.iter().enumerate() {
        if counts[i] > 0 {
            return Some(GroupBadge {
                status,
                count: counts.iter().sum(),
            });
        }
    }
    None
}

/// The group a probed cwd resolves to under `grouping`: the repo home when
/// the cache found one, otherwise Scratch — or the cwd itself under
/// repo-or-directory grouping, so a shell in a plain folder still gets a
/// header. `known` is the cache's three-valued answer; a probe that never
/// ran resolves to `None`, no decision, and the tab keeps whatever group it
/// already has rather than bouncing through Scratch mid-probe.
pub(crate) fn resolved_group(
    grouping: SidebarGrouping,
    known: Option<Option<PathBuf>>,
    cwd: &Path,
) -> Option<Option<PathBuf>> {
    Some(match known? {
        Some(root) => Some(root),
        None if grouping == SidebarGrouping::RepoOrDirectory => Some(cwd.to_path_buf()),
        None => None,
    })
}

#[derive(Debug, PartialEq)]
pub(crate) struct Section {
    pub(crate) key: Option<PathBuf>,
    pub(crate) name: Option<String>,
    pub(crate) tabs: Vec<usize>,
}

pub(crate) fn sidebar_sections(keys: &[Option<PathBuf>]) -> Vec<Section> {
    let mut group_order: Vec<&PathBuf> = Vec::new();
    for k in keys.iter().flatten() {
        if !group_order.iter().any(|g| *g == k) {
            group_order.push(k);
        }
    }
    if group_order.is_empty() {
        return vec![Section {
            key: None,
            name: None,
            tabs: (0..keys.len()).collect(),
        }];
    }
    let names = group_names(&group_order);
    let mut sections: Vec<Section> = group_order
        .iter()
        .zip(names)
        .map(|(root, name)| Section {
            key: Some((*root).clone()),
            name: Some(name),
            tabs: (0..keys.len())
                .filter(|&i| keys[i].as_ref() == Some(*root))
                .collect(),
        })
        .collect();
    let scratch: Vec<usize> = (0..keys.len()).filter(|&i| keys[i].is_none()).collect();
    if !scratch.is_empty() {
        sections.push(Section {
            key: None,
            name: Some(t(L10nKey::SidebarScratchGroup).to_string()),
            tabs: scratch,
        });
    }
    sections
}

pub(crate) fn reordered_rows(
    keys: &[Option<PathBuf>],
    group: &Option<PathBuf>,
    visible: &[usize],
    from: usize,
    to: usize,
) -> Option<Vec<usize>> {
    let (&moved, &anchor) = (visible.get(from)?, visible.get(to)?);
    if moved == anchor {
        return None;
    }
    let mut members: Vec<usize> = (0..keys.len()).filter(|&i| keys[i] == *group).collect();
    members.retain(|&i| i != moved);
    let at = members.iter().position(|&i| i == anchor)? + usize::from(to > from);
    members.insert(at, moved);

    let mut out: Vec<usize> = Vec::with_capacity(keys.len());
    for g in sidebar_sections(keys).iter().map(|s| &s.key) {
        if g == group {
            out.extend_from_slice(&members);
        } else {
            out.extend((0..keys.len()).filter(|&i| keys[i] == *g));
        }
    }
    Some(out)
}

pub(crate) fn regrouped_order(
    keys: &[Option<PathBuf>],
    from: &Path,
    to: &Path,
) -> Option<Vec<usize>> {
    if from == to {
        return None;
    }
    let mut order: Vec<&PathBuf> = Vec::new();
    for k in keys.iter().flatten() {
        if !order.iter().any(|g| *g == k) {
            order.push(k);
        }
    }
    let fi = order.iter().position(|g| g.as_path() == from)?;
    let ti = order.iter().position(|g| g.as_path() == to)?;
    let moved = order.remove(fi);
    order.insert(ti, moved);

    let mut out: Vec<usize> = Vec::with_capacity(keys.len());
    for g in &order {
        out.extend((0..keys.len()).filter(|&i| keys[i].as_ref() == Some(*g)));
    }
    out.extend((0..keys.len()).filter(|&i| keys[i].is_none()));
    Some(out)
}

pub(crate) fn group_names(roots: &[&PathBuf]) -> Vec<String> {
    let comps: Vec<Vec<String>> = roots
        .iter()
        .map(|r| {
            r.components()
                .filter(|c| matches!(c, std::path::Component::Normal(_)))
                .map(|c| c.as_os_str().to_string_lossy().to_string())
                .collect()
        })
        .collect();
    let mut depth = vec![1usize; roots.len()];
    loop {
        let names: Vec<String> = comps
            .iter()
            .zip(&depth)
            .enumerate()
            .map(|(i, (c, &d))| {
                if c.is_empty() {
                    roots[i].display().to_string()
                } else {
                    c[c.len().saturating_sub(d)..].join("/")
                }
            })
            .collect();
        let mut grew = false;
        for i in 0..names.len() {
            let collides = names
                .iter()
                .enumerate()
                .any(|(j, n)| j != i && *n == names[i]);
            if collides && depth[i] < comps[i].len() {
                depth[i] += 1;
                grew = true;
            }
        }
        if !grew {
            return names;
        }
    }
}

/// A configured display name replaces the derived one for its group; every
/// other section keeps what `group_names` computed. Applied after
/// `sidebar_sections` so an override never participates in (nor disturbs)
/// the collision disambiguation — two overridden names may read alike, the
/// path still tells the groups apart. An empty label is a hand-edit
/// footgun, not a rename: it is skipped so the derived name survives.
pub(crate) fn apply_repo_labels(
    sections: &mut [Section],
    labels: &std::collections::HashMap<String, String>,
) {
    for section in sections {
        let Some(root) = section.key.as_ref() else {
            continue;
        };
        if let Some(label) = labels
            .get(root.to_string_lossy().as_ref())
            .filter(|label| !label.is_empty())
        {
            section.name = Some(label.clone());
        }
    }
}

/// The config's spelling of a group's fold state: the repo root's path
/// string, or `""` for Scratch — the one key no repo root can spell
/// (upstream's `collapse_key`, minus its custom-group arm).
pub(crate) fn collapse_key(key: &Option<PathBuf>) -> String {
    match key {
        Some(root) => root.to_string_lossy().into_owned(),
        None => String::new(),
    }
}

/// The RECENT row's "how long ago" column: the demo's compact mono stamps
/// (`12m`, `1d`), one step coarser per range. Symbols, not localized words —
/// the row's time is a micro-label, and the ladder's units (m/h/d/w/mo) are
/// the ones the demo itself uses. Zero or a future stamp means "now".
pub(crate) fn compact_time_ago(now: u64, then: u64) -> String {
    const MINUTE: u64 = 60;
    const HOUR: u64 = 60 * MINUTE;
    const DAY: u64 = 24 * HOUR;
    const WEEK: u64 = 7 * DAY;
    const MONTH: u64 = 30 * DAY;
    if then == 0 || now <= then {
        return "now".to_string();
    }
    let secs = now - then;
    match secs {
        s if s < MINUTE => "now".to_string(),
        s if s < HOUR => format!("{}m", s / MINUTE),
        s if s < DAY => format!("{}h", s / HOUR),
        s if s < WEEK => format!("{}d", s / DAY),
        s if s < MONTH => format!("{}w", s / WEEK),
        s => format!("{}mo", s / MONTH),
    }
}
