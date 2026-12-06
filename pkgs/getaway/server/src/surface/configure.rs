use std::collections::VecDeque;

const MAX_CONFIGURES: usize = 32;

#[derive(Default)]
pub struct Configures<T> {
    sent: VecDeque<(u32, T)>,
    last: Option<T>,
    acked: Option<u32>,
}

impl<T: Copy> Configures<T> {
    pub fn last(&self) -> Option<T> {
        self.last
    }

    pub fn acked(&self) -> Option<u32> {
        self.acked
    }

    pub fn outstanding(&self) -> bool {
        self.sent.back().is_some_and(|&(serial, _)| self.acked.is_none_or(|a| !reached(a, serial)))
    }

    pub fn send(&mut self, serial: u32, state: T) {
        if self.sent.len() == MAX_CONFIGURES {
            self.sent.pop_front();
        }
        self.sent.push_back((serial, state));
        self.last = Some(state);
    }

    pub fn ack(&mut self, serial: u32) -> bool {
        let after = self.acked.and_then(|a| self.sent.iter().position(|c| c.0 == a)).map_or(0, |i| i + 1);
        let valid = self.sent.range(after..).any(|c| c.0 == serial);
        if valid {
            self.acked = Some(serial);
        }
        valid
    }

    pub fn get(&self, serial: u32) -> Option<T> {
        self.sent.iter().find(|c| c.0 == serial).map(|c| c.1)
    }

    pub fn unmap(&mut self) {
        (self.last, self.acked) = (None, None);
        self.sent.clear();
    }
}

pub fn reached(acked: u32, serial: u32) -> bool {
    acked.wrapping_sub(serial) < 1 << 31
}
