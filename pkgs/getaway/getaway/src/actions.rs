use crate::{
    State,
    cli::{Action, Direction, Message, Request, Target, Turn},
    client, control, logging, output, render, xdg,
};
use clap::Parser;
use std::fmt::Write;
use wm::{Dir, Picked};

type Reply = Result<String, String>;

pub fn command(st: &mut State, args: &[String]) -> Reply {
    match Request::try_parse_from(args).map_err(|e| e.to_string())?.message {
        Message::Action(action) => perform(st, &action).map(|()| String::new()),
        Message::Outputs => Ok(output::list(st)),
        Message::Log { filter: None } => Ok(format!("{}\n", logging::filter().unwrap_or_default())),
        Message::Log { filter: Some(spec) } => {
            logging::set_filter(logging::Filter::parse(&spec)?);
            log::info!("logging {spec}");
            Ok(String::new())
        }
        Message::Stats { seconds: None } => Ok(format!("{}\n", st.profile.interval())),
        Message::Stats { seconds: Some(seconds) } => {
            st.profile.set_interval(seconds);
            Ok(String::new())
        }
        Message::Inputs => Ok(st.backend.inputs().into_iter().fold(String::new(), |mut out, (kind, name)| {
            let _ = writeln!(out, "{}\t{name}", kind.name());
            out
        })),
        Message::Focused { what, id } => {
            let wm = &st.wm;
            let (picked, area) = match what {
                Target::Window => (wm.focused().map(Picked::Window), wm.focused_rect()),
                Target::Workspace => (Some(wm.focused_workspace()), wm.screen().map(|s| s.1)),
                Target::Output => (wm.focused_output().map(Picked::Output), wm.screen().map(|s| s.0)),
            };
            let (Some(picked), Some(r)) = (picked, area) else { return Err("nothing has the focus".into()) };
            match id {
                true => control::identify(st, picked).ok_or("nothing to identify".into()),
                false => Ok(format!("{},{} {}x{}\n", r.x, r.y, r.w, r.h)),
            }
        }
    }
}

impl From<Direction> for Dir {
    fn from(direction: Direction) -> Self {
        match direction {
            Direction::Left => Dir::Left,
            Direction::Down => Dir::Down,
            Direction::Up => Dir::Up,
            Direction::Right => Dir::Right,
        }
    }
}

pub fn perform(st: &mut State, action: &Action) -> Result<(), String> {
    st.changed.layout = true;
    match action {
        Action::Focus { direction } => st.wm.navigate((*direction).into()),
        Action::Move { direction, step } => st.wm.rearrange((*direction).into(), *step),
        Action::Edge { direction } => st.wm.switch((*direction).into()),
        Action::Rotate { turn } => st.wm.rotate(*turn == Turn::Clockwise),
        Action::Flip => st.wm.flip(),
        Action::Close => {
            if let Some(window) = st.wm.focused() {
                xdg::close(st, window);
            }
        }
        Action::Kill => {
            if let Some(&(client, _)) = st.wm.focused().and_then(|w| st.shell.toplevels.get(&w)) {
                client::kill(st, client);
            }
        }
        Action::Fullscreen => st.wm.toggle_fullscreen(),
        Action::Workspace { number } => st.wm.show((*number).into()),
        Action::NextWorkspace => st.wm.cycle_workspaces(true),
        Action::PreviousWorkspace => st.wm.cycle_workspaces(false),
        Action::LastWorkspace => st.wm.show_last(),
        Action::MoveToWorkspace { number } => st.wm.move_to((*number).into()),
        Action::WarpPointer => st.wm.warp_pointer(),
        Action::Mirror { output, source } => output::mirror(st, output, source)?,
        Action::FreezeMirrors { freeze } => render::freeze_mirrors(st, *freeze),
        Action::Exec { command } => st.spawn(&["sh".into(), "-c".into(), command.join(" ")]),
        Action::SwitchVt { number } => st.backend.switch_vt(*number),
        Action::Reload => st.reload()?,
        Action::Quit => st.quit = true,
        Action::PickAccept => {
            if let Some(picked) = st.wm.pick_target() {
                control::finish(st, Some(picked));
            }
        }
        Action::PickCancel => control::finish(st, None),
        Action::PickNext => st.wm.pick_toggle(true),
        Action::PickPrevious => st.wm.pick_toggle(false),
        Action::None => {}
    }
    Ok(())
}
