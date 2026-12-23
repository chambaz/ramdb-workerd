use ramdb_ops::{Change, Record};
use serde::{Deserialize, Serialize};

pub const TEAMS: u32 = 16;
pub const PITCHES: u32 = 32;

#[derive(Default, Serialize, Deserialize, Debug, PartialEq, Eq)]
pub struct Team {
    pub wins: u64,
    pub draws: u64,
    pub losses: u64,
    pub scored: u64,
    pub conceded: u64,
}

#[derive(Serialize, Deserialize, PartialEq, Eq)]
pub struct Score {
    goals: u8,
    against: u8,
}

#[derive(Serialize, Deserialize, Debug, PartialEq, Eq)]
pub struct Standing {
    played: u64,
    points: u64,
}

impl Record for Team {
    type Op = Score;
    type Reply = Standing;

    fn apply(&self, score: &Score) -> Change<Self, Standing> {
        let (a, b) = (score.goals, score.against);
        let next = Team {
            wins: self.wins + u64::from(a > b),
            draws: self.draws + u64::from(a == b),
            losses: self.losses + u64::from(a < b),
            scored: self.scored + u64::from(a),
            conceded: self.conceded + u64::from(b),
        };
        let reply = Standing {
            played: next.wins + next.draws + next.losses,
            points: 3 * next.wins + next.draws,
        };
        Change::Set(next, reply)
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Match {
    pub pitch: u32,
    pub number: u32,
    home: u32,
    away: u32,
    goals: [u8; 2],
}

impl Match {
    // Validate the whole fixture before either team is touched. Both edits
    // are unconditional. Even 32 pitches × u32::MAX matches fit u64 totals.
    pub fn edits(&self) -> Option<Vec<(u32, Score)>> {
        if self.home == self.away || self.home >= TEAMS || self.away >= TEAMS {
            return None;
        }
        let [a, b] = self.goals;
        Some(vec![
            (
                self.home,
                Score {
                    goals: a,
                    against: b,
                },
            ),
            (
                self.away,
                Score {
                    goals: b,
                    against: a,
                },
            ),
        ])
    }
}
