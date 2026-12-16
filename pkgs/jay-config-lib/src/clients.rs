use jay_config::client::{
    CC_DATA_CONTROL, CC_FOREIGN_TOPLEVEL_LIST, CC_FOREIGN_TOPLEVEL_MANAGER, CC_HEAD_MANAGER,
    CC_IDLE_NOTIFIER, CC_LAYER_SHELL, CC_SCREENCOPY, CC_SESSION_LOCK, CC_WORKSPACE_MANAGER,
    ClientCriterion,
};

pub fn setup() {
    let capabilities = [
        ("i3bar-wl", CC_LAYER_SHELL | CC_WORKSPACE_MANAGER),
        ("grim", CC_SCREENCOPY),
        (
            "ninjabrain-box",
            CC_DATA_CONTROL | CC_FOREIGN_TOPLEVEL_MANAGER | CC_LAYER_SHELL,
        ),
        ("xdg-desktop-portal-blit", CC_SCREENCOPY | CC_FOREIGN_TOPLEVEL_LIST),
        ("shikane", CC_HEAD_MANAGER),
        ("swayidle", CC_IDLE_NOTIFIER),
        ("swaylock", CC_LAYER_SHELL | CC_SESSION_LOCK),
        ("swaync", CC_LAYER_SHELL),
        ("wayland-pipewire-idle-inhibit", CC_LAYER_SHELL),
        ("wl-copy|wl-paste", CC_DATA_CONTROL),
        ("wl-clip-persist", CC_DATA_CONTROL),
        ("wl-mirror", CC_SCREENCOPY),
    ];

    // by basename, which survives rebuilds; nix wrappers exec `.<name>-wrapped`
    for (name, capabilities) in capabilities {
        ClientCriterion::ExeRegex(&format!(r"/\.?({name})(-wrapped)?$"))
            .to_matcher()
            .set_capabilities(capabilities);
    }
}
