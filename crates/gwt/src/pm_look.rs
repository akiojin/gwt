//! What the Project Manager is called and drawn as (work-slots FR-002). The
//! name is only shown on this computer and its phones: agents, Issues and pull
//! requests never get it.

use std::{
    io::Cursor,
    path::{Path, PathBuf},
    sync::{Mutex, PoisonError},
};

use base64::{engine::general_purpose::STANDARD, Engine as _};
use gwt_config::pm_look::{PmIcon, PmLook};
use serde::{Deserialize, Serialize};

use crate::{
    agent_names::{AgentAvatar, AgentAvatarKind, AVATAR_COLOR_COUNT, AVATAR_PRESET_IDS},
    project_pictures,
};

pub const NAME_MAX_CHARS: usize = 40;
/// What it is called without a name, so none of these is kept as one.
pub(crate) const ROLES: [&str; 2] = ["Project Manager", "PM"];
/// A phone shows the picture small and gets it with every news of its project.
const PHONE_SIDE: u32 = 64;

/// What a person chose as the icon.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum PmIconChoice {
    Initial {
        #[serde(default)]
        color: Option<u8>,
    },
    Drawing {
        id: String,
    },
    /// A PNG in Base64, cut to a square by the page.
    Picture {
        png: String,
    },
}

/// The look as a page draws it.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize)]
pub struct PmLookView {
    pub name: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub color: Option<u8>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub drawing: Option<String>,
    /// The address of the picture; on a phone, the picture itself in Base64,
    /// or empty if it cannot be read.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub picture: Option<String>,
}

pub fn view(look: &PmLook) -> PmLookView {
    let mut view = PmLookView {
        name: look.name.clone(),
        ..Default::default()
    };
    match &look.icon {
        PmIcon::Initial { color } => view.color = *color,
        PmIcon::Drawing { id } => view.drawing = Some(id.clone()),
        PmIcon::Picture { file } => view.picture = Some(project_pictures::address(file)),
    }
    view
}

/// The PM of a project in a sentence: its name, if it has one, and its role.
pub fn called(look: &PmLook, project: &str) -> String {
    if look.name.is_empty() {
        format!("{project} PM")
    } else {
        format!("{} ({project} PM)", look.name)
    }
}

/// A phone reaches no address of this computer, so it gets the picture.
pub fn phone_view(directory: &Path, look: &PmLook) -> PmLookView {
    PmLookView {
        picture: match &look.icon {
            PmIcon::Picture { file } => Some(small(directory, file).unwrap_or_default()),
            _ => None,
        },
        ..view(look)
    }
}

/// The last picture that was made small. A phone asks every few seconds, and
/// the name of a kept picture stands for what it holds.
static SMALL: Mutex<Option<(PathBuf, String)>> = Mutex::new(None);

fn small(directory: &Path, file: &str) -> Option<String> {
    let path = project_pictures::file(directory, file)?;
    let mut last = SMALL.lock().unwrap_or_else(PoisonError::into_inner);
    if last.as_ref().is_none_or(|(of, _)| *of != path) {
        *last = Some((path.clone(), made_small(&path)?));
    }
    last.as_ref().map(|(_, picture)| picture.clone())
}

fn made_small(path: &Path) -> Option<String> {
    let kept = std::fs::read(path).ok()?;
    let picture = image::load_from_memory_with_format(&kept, image::ImageFormat::Png).ok()?;
    let mut drawn = Vec::new();
    picture
        .resize_exact(
            PHONE_SIDE,
            PHONE_SIDE,
            image::imageops::FilterType::Triangle,
        )
        .write_to(&mut Cursor::new(&mut drawn), image::ImageFormat::Png)
        .ok()?;
    Some(STANDARD.encode(drawn))
}

/// The name as it is kept: one line, or empty for the role alone.
pub fn cleaned_name(name: &str) -> Result<String, String> {
    if name.chars().any(|c| c.is_control() && !c.is_whitespace()) {
        return Err("This name holds a character that cannot be shown.".into());
    }
    let name = name.split_whitespace().collect::<Vec<_>>().join(" ");
    if name.chars().count() > NAME_MAX_CHARS {
        return Err(format!("A name is up to {NAME_MAX_CHARS} characters long."));
    }
    Ok(if ROLES.iter().any(|role| name.eq_ignore_ascii_case(role)) {
        String::new()
    } else {
        name
    })
}

/// Keeps what was chosen. A picture becomes gwt's own copy.
pub fn kept_icon(directory: &Path, choice: PmIconChoice) -> Result<PmIcon, String> {
    match choice {
        PmIconChoice::Initial { color } => match color {
            Some(color) if !(1..=AVATAR_COLOR_COUNT).contains(&color) => {
                Err("Choose one of the colors.".into())
            }
            color => Ok(PmIcon::Initial { color }),
        },
        PmIconChoice::Drawing { id } if AVATAR_PRESET_IDS.contains(&id.as_str()) => {
            Ok(PmIcon::Drawing { id })
        }
        PmIconChoice::Drawing { .. } => Err("Choose one of the drawings.".into()),
        PmIconChoice::Picture { png } => {
            project_pictures::keep(directory, &png).map(|file| PmIcon::Picture { file })
        }
    }
}

/// What an earlier version of gwt registered for the Project Manager, until a
/// person chooses here. An icon that cannot be read is left out.
pub fn inherited(directory: &Path, registered: Option<(String, AgentAvatar)>) -> PmLook {
    let Some((name, avatar)) = registered else {
        return PmLook::default();
    };
    let choice = match avatar.kind {
        AgentAvatarKind::Default => Some(PmIconChoice::Initial {
            color: avatar.color,
        }),
        AgentAvatarKind::Preset => avatar.preset_id.map(|id| PmIconChoice::Drawing { id }),
        AgentAvatarKind::Upload => avatar
            .image
            .as_deref()
            .and_then(|image| image.split_once(','))
            .map(|(_, png)| PmIconChoice::Picture { png: png.into() }),
    };
    PmLook {
        name: cleaned_name(&name).unwrap_or_default(),
        icon: choice
            .and_then(|choice| kept_icon(directory, choice).ok())
            .unwrap_or_default(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn png(side: u32) -> String {
        let mut drawn = Vec::new();
        image::RgbaImage::from_pixel(side, side, image::Rgba([10, 120, 200, 255]))
            .write_to(&mut Cursor::new(&mut drawn), image::ImageFormat::Png)
            .unwrap();
        STANDARD.encode(drawn)
    }

    #[test]
    fn a_name_is_one_short_line_and_the_role_is_no_name() {
        assert_eq!(cleaned_name("  Test \n Pilot ").unwrap(), "Test Pilot");
        assert_eq!(cleaned_name("project manager").unwrap(), "");
        assert_eq!(cleaned_name("  ").unwrap(), "");
        assert_eq!(cleaned_name(&"あ".repeat(NAME_MAX_CHARS)).unwrap().chars().count(), 40);
        assert!(cleaned_name(&"a".repeat(NAME_MAX_CHARS + 1)).is_err());
        assert!(cleaned_name("a\u{0007}").is_err());
    }

    #[test]
    fn a_name_always_stands_with_the_role() {
        let named = PmLook {
            name: "Test Pilot".into(),
            ..Default::default()
        };
        assert_eq!(called(&named, "Alpha"), "Test Pilot (Alpha PM)");
        assert_eq!(called(&PmLook::default(), "Alpha"), "Alpha PM");
    }

    #[test]
    fn an_icon_is_a_letter_a_drawing_or_a_copy_of_a_picture() {
        let folder = tempfile::tempdir().unwrap();
        let keep = |choice| kept_icon(folder.path(), choice);
        assert!(keep(PmIconChoice::Initial { color: Some(6) }).is_ok());
        assert!(keep(PmIconChoice::Initial { color: Some(7) }).is_err());
        assert!(keep(PmIconChoice::Drawing { id: "fox".into() }).is_ok());
        assert!(keep(PmIconChoice::Drawing { id: "dragon".into() }).is_err());
        assert!(keep(PmIconChoice::Picture { png: "none".into() }).is_err());
        let icon = keep(PmIconChoice::Picture { png: png(128) }).unwrap();
        let look = PmLook {
            name: "Test Pilot".into(),
            icon,
        };
        let address = view(&look).picture.unwrap();
        assert!(address.starts_with("/project-pictures/"), "{address}");
        // A phone reaches no address here: it gets a small copy of it.
        let sent = phone_view(folder.path(), &look).picture.unwrap();
        let sent = image::load_from_memory(&STANDARD.decode(sent).unwrap()).unwrap();
        assert_eq!((sent.width(), sent.height()), (64, 64));
        // One whose file is gone is still a choice: the phone shows the letter.
        let gone = PmLook {
            name: String::new(),
            icon: PmIcon::Picture { file: "gone.png".into() },
        };
        assert_eq!(phone_view(folder.path(), &gone).picture.as_deref(), Some(""));
        assert_eq!(phone_view(folder.path(), &PmLook::default()).picture, None);
    }

    #[test]
    fn what_was_registered_before_is_the_first_look() {
        let folder = tempfile::tempdir().unwrap();
        let from = |name: &str, avatar| inherited(folder.path(), Some((name.into(), avatar)));
        assert_eq!(inherited(folder.path(), None), PmLook::default());
        assert_eq!(
            from("Project Manager", AgentAvatar::default()),
            PmLook::default()
        );
        let picture = from(
            "Test Pilot",
            AgentAvatar {
                kind: AgentAvatarKind::Upload,
                image: Some(format!("data:image/png;base64,{}", png(96))),
                ..Default::default()
            },
        );
        assert_eq!(picture.name, "Test Pilot");
        assert!(matches!(picture.icon, PmIcon::Picture { .. }));
        let drawing = from(
            "Test Pilot",
            AgentAvatar {
                kind: AgentAvatarKind::Preset,
                preset_id: Some("owl".into()),
                ..Default::default()
            },
        );
        assert_eq!(drawing.icon, PmIcon::Drawing { id: "owl".into() });
        let unreadable = from(
            "Test Pilot",
            AgentAvatar {
                kind: AgentAvatarKind::Upload,
                image: Some("data:image/png;base64,AAAA".into()),
                ..Default::default()
            },
        );
        assert_eq!(unreadable.icon, PmIcon::default());
    }
}
