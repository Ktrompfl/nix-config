use crate::{
    cli::{Action, Bind, Direction, Message, Request, Target, Turn},
    config::{Binds, Chord, Config},
};
use clap::Parser;
use server::SharedConfig;
use std::{cell::RefCell, path::PathBuf, rc::Rc};
use wm::{ALT, CTRL, Dir, LOGO, Mods, Policy, Restrict, SHIFT, Trigger, WindowManager};
use wm_tiles::TileWm;

pub struct Desktop {
    wm: TileWm,
    binds: Binds,
    pick_binds: Binds,
    server: SharedConfig,
    path: Option<PathBuf>,
}

impl Desktop {
    pub fn new(config: Config, path: Option<PathBuf>) -> Self {
        let server = Rc::new(RefCell::new(config.server()));
        let wm = TileWm::new(config.theme, config.window_management_key.mods);
        Self { wm, binds: config.binds, pick_binds: config.pick_binds, server, path }
    }

    pub fn server(&self) -> SharedConfig {
        self.server.clone()
    }

    fn find(&self, mods: Mods, trigger: Trigger, restrict: Restrict) -> Option<&Bind> {
        let chord = Chord { mods: mods & (SHIFT | CTRL | ALT | LOGO), trigger: Some(trigger) };
        let picking = self.wm.picking();
        let allowed = |b: &&Bind| match restrict {
            Restrict::None => true,
            Restrict::Inhibited => !b.inhibitable,
            Restrict::Locked => b.locked,
        };
        let pick = self.pick_binds.get(&chord).filter(|_| picking).filter(allowed);
        pick.or_else(|| self.binds.get(&chord).filter(|b| b.locked || !picking).filter(allowed))
    }
}

impl Policy for Desktop {
    fn wm(&mut self) -> &mut dyn WindowManager {
        &mut self.wm
    }

    fn bound(&self, mods: Mods, trigger: Trigger, restrict: Restrict) -> bool {
        self.find(mods, trigger, restrict).is_some()
    }

    fn trigger(
        &mut self,
        mods: Mods,
        trigger: Trigger,
        restrict: Restrict,
        requests: &mut Vec<wm::Request>,
    ) -> Option<bool> {
        let bind = self.find(mods, trigger, restrict)?.clone();
        perform(&bind.action, &mut self.wm, requests);
        Some(bind.repeat)
    }

    fn reload(&mut self) -> Result<(), String> {
        let config = Config::load(self.path.as_deref())?;
        *self.server.borrow_mut() = config.server();
        self.wm.configure(config.theme, config.window_management_key.mods);
        (self.binds, self.pick_binds) = (config.binds, config.pick_binds);
        Ok(())
    }

    fn command(&mut self, args: &[String], requests: &mut Vec<wm::Request>) -> Result<String, String> {
        let wm = &mut self.wm;
        match Request::try_parse_from(args).map_err(|e| e.to_string())?.message {
            Message::Action(action) => perform(&action, wm, requests),
            Message::Outputs => requests.push(wm::Request::Outputs),
            Message::Inputs => requests.push(wm::Request::Inputs),
            Message::Focused { what, id } => {
                let (picked, area) = match what {
                    Target::Window => (wm.focused().map(wm::Picked::Window), wm.focused_rect()),
                    Target::Workspace => (Some(wm.focused_workspace()), wm.screen().map(|s| s.1)),
                    Target::Output => (wm.focused_output().map(wm::Picked::Output), wm.screen().map(|s| s.0)),
                };
                let (Some(picked), Some(r)) = (picked, area) else { return Err("nothing has the focus".into()) };
                if !id {
                    return Ok(format!("{},{} {}x{}\n", r.x, r.y, r.w, r.h));
                }
                requests.push(wm::Request::Identify(picked));
            }
        }
        Ok(String::new())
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

fn perform(action: &Action, wm: &mut TileWm, requests: &mut Vec<wm::Request>) {
    match action {
        Action::Focus { direction } => wm.navigate((*direction).into()),
        Action::Move { direction, step } => wm.rearrange((*direction).into(), *step),
        Action::Edge { direction } => wm.switch((*direction).into()),
        Action::Rotate { turn } => wm.rotate(*turn == Turn::Clockwise),
        Action::Flip => wm.flip(),
        Action::Close => requests.extend(wm.focused().map(wm::Request::Close)),
        Action::Kill => requests.extend(wm.focused().map(wm::Request::Kill)),
        Action::Fullscreen => wm.toggle_fullscreen(),
        Action::Workspace { number } => wm.show((*number).into()),
        Action::NextWorkspace => wm.cycle_workspaces(true),
        Action::PreviousWorkspace => wm.cycle_workspaces(false),
        Action::LastWorkspace => wm.show_last(),
        Action::MoveToWorkspace { number } => wm.move_to((*number).into()),
        Action::WarpPointer => wm.warp_pointer(),
        Action::Mirror { output, source } => {
            requests.push(wm::Request::Mirror { output: output.clone(), source: source.clone() })
        }
        Action::FreezeMirrors { freeze } => requests.push(wm::Request::FreezeMirrors(*freeze)),
        Action::Exec { command } => {
            requests.push(wm::Request::Spawn(vec!["sh".into(), "-c".into(), command.join(" ")]))
        }
        Action::SwitchVt { number } => requests.push(wm::Request::SwitchVt(*number)),
        Action::Reload => requests.push(wm::Request::Reload),
        Action::Quit => requests.push(wm::Request::Quit),
        Action::PickAccept => requests.extend(wm.pick_target().map(|target| wm::Request::Pick(Some(target)))),
        Action::PickCancel => requests.push(wm::Request::Pick(None)),
        Action::PickNext => wm.pick_toggle(true),
        Action::PickPrevious => wm.pick_toggle(false),
        Action::None => {}
    }
}
