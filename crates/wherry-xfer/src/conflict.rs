use crate::api::ConflictAction;

pub(crate) enum Decision {
    Overwrite,
    Resume(u64),
    Skip(String),
}

pub(crate) fn decide(
    action: ConflictAction,
    src_size: u64,
    src_mtime: Option<i64>,
    tgt_size: u64,
    tgt_mtime: Option<i64>,
    can_resume: bool,
) -> Decision {
    match action {
        ConflictAction::OverwriteIfNewer => match (src_mtime, tgt_mtime) {
            (Some(s), Some(t)) if s <= t => Decision::Skip("target is not older than source".into()),
            _ => Decision::Overwrite,
        },
        ConflictAction::OverwriteIfDifferentSize => {
            if src_size == tgt_size {
                Decision::Skip("target has the same size".into())
            } else {
                Decision::Overwrite
            }
        }
        ConflictAction::Resume => {
            if can_resume && tgt_size < src_size {
                Decision::Resume(tgt_size)
            } else {
                Decision::Overwrite
            }
        }
        ConflictAction::Skip => Decision::Skip("target exists".into()),
        ConflictAction::Overwrite | ConflictAction::Ask | ConflictAction::Rename => Decision::Overwrite,
    }
}

pub(crate) fn numbered(name: &str, n: u32) -> String {
    match name.rfind('.') {
        Some(i) if i > 0 => format!("{} ({n}){}", &name[..i], &name[i..]),
        _ => format!("{name} ({n})"),
    }
}
