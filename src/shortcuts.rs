use std::collections::BTreeMap;
use std::rc::Rc;

use gpui_kit::*;

use crate::i18n::t;
use crate::remote_editor::SaveTextFile;

pub const WORKSPACE_CONTEXT: &str = "Workspace";

actions!(
    wqshell,
    [
        OpenSettings,
        OpenHttpForwardSettings,
        OpenHomeTab,
        CloseTab,
        ReopenTab,
        NextTab,
        PreviousTab,
        QuickConnect,
        CommandHistory,
        ToggleTerminalFullscreen,
        ToggleTerminalSplit,
        TerminalTab,
        TerminalBackTab
    ]
);

pub struct ShortcutSpec {
    pub id: &'static str,
    pub label: &'static str,
    pub group: &'static str,
    pub context: Option<&'static str>,
    pub mac: &'static str,
    pub other: &'static str,
    pub action: fn() -> Box<dyn Action>,
}

pub const SHORTCUTS: [ShortcutSpec; 11] = [
    ShortcutSpec {
        id: "open-settings",
        label: "Open settings",
        group: "General",
        context: None,
        mac: "cmd-,",
        other: "ctrl-,",
        action: || Box::new(OpenSettings),
    },
    ShortcutSpec {
        id: "close-tab",
        label: "Close tab",
        group: "Tabs",
        context: Some(WORKSPACE_CONTEXT),
        mac: "cmd-w",
        other: "ctrl-w",
        action: || Box::new(CloseTab),
    },
    ShortcutSpec {
        id: "reopen-tab",
        label: "Reopen closed terminal",
        group: "Tabs",
        context: Some(WORKSPACE_CONTEXT),
        mac: "cmd-shift-t",
        other: "ctrl-shift-t",
        action: || Box::new(ReopenTab),
    },
    ShortcutSpec {
        id: "connection-manager",
        label: "New tab",
        group: "Tabs",
        context: Some(WORKSPACE_CONTEXT),
        mac: "cmd-t",
        other: "ctrl-t",
        action: || Box::new(OpenHomeTab),
    },
    ShortcutSpec {
        id: "next-tab",
        label: "Next tab",
        group: "Tabs",
        context: Some(WORKSPACE_CONTEXT),
        mac: "cmd-shift-]",
        other: "ctrl-shift-]",
        action: || Box::new(NextTab),
    },
    ShortcutSpec {
        id: "previous-tab",
        label: "Previous tab",
        group: "Tabs",
        context: Some(WORKSPACE_CONTEXT),
        mac: "cmd-shift-[",
        other: "ctrl-shift-[",
        action: || Box::new(PreviousTab),
    },
    ShortcutSpec {
        id: "quick-connect",
        label: "Quick connect",
        group: "General",
        context: Some(WORKSPACE_CONTEXT),
        mac: "cmd-k",
        other: "ctrl-shift-k",
        action: || Box::new(QuickConnect),
    },
    ShortcutSpec {
        id: "command-history",
        label: "Command history",
        group: "Terminal",
        context: Some("Terminal"),
        mac: "cmd-shift-h",
        other: "ctrl-shift-h",
        action: || Box::new(CommandHistory),
    },
    ShortcutSpec {
        id: "save-file",
        label: "Save file",
        group: "Editor",
        context: Some("RemoteEditor"),
        mac: "cmd-s",
        other: "ctrl-s",
        action: || Box::new(SaveTextFile),
    },
    ShortcutSpec {
        id: "terminal-fullscreen",
        label: "Terminal fullscreen",
        group: "Terminal",
        context: Some(WORKSPACE_CONTEXT),
        mac: "cmd-shift-f11",
        other: "ctrl-shift-f11",
        action: || Box::new(ToggleTerminalFullscreen),
    },
    ShortcutSpec {
        id: "terminal-split",
        label: "Toggle terminal split",
        group: "Terminal",
        context: Some(WORKSPACE_CONTEXT),
        mac: "cmd-\\",
        other: "ctrl-shift-\\",
        action: || Box::new(ToggleTerminalSplit),
    },
];

impl ShortcutSpec {
    pub fn default_keys(&self) -> &'static str {
        if cfg!(target_os = "macos") {
            self.mac
        } else {
            self.other
        }
    }

    pub fn keys(&self, overrides: &BTreeMap<String, Option<String>>) -> Option<String> {
        overrides
            .get(self.id)
            .cloned()
            .unwrap_or_else(|| Some(self.default_keys().into()))
    }
}

pub fn init(cx: &mut App) {
    let kit: Vec<KeyBinding> = cx.key_bindings().borrow().bindings().cloned().collect();
    cx.set_global(KitBindings(kit));
    apply(&BTreeMap::new(), cx);
}

pub fn apply(overrides: &BTreeMap<String, Option<String>>, cx: &mut App) {
    let kit = cx
        .try_global::<KitBindings>()
        .map(|bindings| bindings.0.clone())
        .unwrap_or_else(|| cx.key_bindings().borrow().bindings().cloned().collect());
    cx.set_global(KitBindings(kit.clone()));
    let bindings = SHORTCUTS
        .iter()
        .filter_map(|spec| {
            let keys = spec.keys(overrides)?;
            let predicate = spec
                .context
                .and_then(|context| KeyBindingContextPredicate::parse(context).ok())
                .map(Rc::new);
            KeyBinding::load(&keys, (spec.action)(), predicate, false, None, cx).ok()
        })
        .collect::<Vec<_>>();
    cx.clear_key_bindings();
    cx.bind_keys(kit);
    cx.bind_keys([
        KeyBinding::new("tab", TerminalTab, Some("Terminal")),
        KeyBinding::new("shift-tab", TerminalBackTab, Some("Terminal")),
    ]);
    cx.bind_keys(bindings);
    #[cfg(target_os = "macos")]
    crate::macos_menu::refresh(cx);
}

pub fn validate(
    os: OperatingSystem,
    index: usize,
    keys: &str,
    overrides: &BTreeMap<String, Option<String>>,
) -> Result<(), String> {
    let Ok(pressed) = Keystroke::parse_with_os(keys, os) else {
        return Err(t!("Enter a valid key combination.").into_owned());
    };
    if keys.is_empty() || keys.chars().any(char::is_whitespace) {
        return Err(t!("Enter a valid key combination.").into_owned());
    }
    for (other_index, other) in SHORTCUTS.iter().enumerate() {
        let contexts = (other.context, SHORTCUTS[index].context);
        // Terminal focus also matches the enclosing workspace and global bindings.
        let overlap = contexts.0 == contexts.1
            || matches!(
                contexts,
                (None, _)
                    | (_, None)
                    | (Some(WORKSPACE_CONTEXT), Some("Terminal"))
                    | (Some("Terminal"), Some(WORKSPACE_CONTEXT))
            );
        if other_index == index || !overlap {
            continue;
        }
        if other
            .keys(overrides)
            .and_then(|keys| Keystroke::parse_with_os(&keys, os).ok())
            == Some(pressed.clone())
        {
            return Err(t!(
                "This key combination is already in use.",
                name = other.label
            )
            .into_owned());
        }
    }
    Ok(())
}

struct KitBindings(Vec<KeyBinding>);
impl Global for KitBindings {}

#[cfg(test)]
mod tests {
    use std::collections::BTreeMap;

    use super::{SHORTCUTS, init, validate};
    use gpui_kit::{OperatingSystem, TestAppContext};

    #[test]
    fn split_shortcut_defaults_and_conflicts() {
        let i = SHORTCUTS
            .iter()
            .position(|s| s.id == "terminal-split")
            .unwrap();
        for (os, keys) in [
            (OperatingSystem::Mac, SHORTCUTS[i].mac),
            (OperatingSystem::Windows, SHORTCUTS[i].other),
        ] {
            assert!(validate(os, i, keys, &BTreeMap::new()).is_ok());
            let overrides = BTreeMap::from([("command-history".into(), Some(keys.into()))]);
            assert!(validate(os, i, keys, &overrides).is_err());
        }
    }

    #[test]
    fn disabled_and_default_shortcuts_resolve_independently() {
        let spec = &SHORTCUTS[0];
        assert_eq!(
            spec.keys(&BTreeMap::new()).as_deref(),
            Some(spec.default_keys())
        );
        let overrides = BTreeMap::from([(spec.id.to_string(), None)]);
        assert_eq!(spec.keys(&overrides), None);
    }

    #[test]
    fn duplicate_shortcuts_are_rejected_in_the_same_context() {
        let mut overrides = BTreeMap::new();
        assert!(validate(OperatingSystem::Mac, 0, "cmd-alt-k", &overrides).is_ok());
        overrides.insert(SHORTCUTS[1].id.to_string(), Some("cmd-alt-k".to_string()));
        assert!(validate(OperatingSystem::Mac, 1, "cmd-alt-k", &overrides).is_ok());
        assert!(validate(OperatingSystem::Mac, 1, "not a key", &overrides).is_err());
        assert!(validate(OperatingSystem::Mac, 2, "cmd-alt-k", &overrides).is_err());
        assert!(validate(OperatingSystem::Mac, 2, "alt-cmd-k", &overrides).is_err());
    }

    #[gpui_kit::test]
    fn initialization_preserves_kit_bindings(cx: &mut TestAppContext) {
        cx.update(gpui_kit::init);
        let before = cx.update(|cx| cx.key_bindings().borrow().bindings().len());
        cx.update(init);
        let after = cx.update(|cx| cx.key_bindings().borrow().bindings().len());
        assert!(after > before, "kit={before}, after={after}");
    }
}
