//! Controller-owned, single-use admission and stop reviews.
use super::*;
use std::time::{Duration, Instant};
use transfer::{Failure, Files, Grant, Review};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", deny_unknown_fields)]
pub(super) enum Intent {
    Create {
        name: Workspace,
        template: Template,
        profile: u8,
        // None creates an empty volume. A copy may include allowed dotfiles.
        project: Option<bool>,
    },
    Stop {
        id: u64,
    },
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "op", deny_unknown_fields)]
pub(super) enum Op {
    Review { intent: Intent },
    Select { token: u64, index: usize },
    Confirm { id: u64, token: u64 },
    Cancel,
}

#[derive(Serialize, Deserialize)]
pub(super) struct Page {
    pub token: u64,
    pub id: u64,
    pub intent: Intent,
    pub route: network::Route,
    pub egress: network::Egress,
    pub work: Option<[u8; 2]>,
    pub project: Option<transfer::Project>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub(super) enum Fault {
    Runtime(Code),
    Project(Failure),
}

impl From<Code> for Fault {
    fn from(value: Code) -> Self {
        Self::Runtime(value)
    }
}
impl From<Failure> for Fault {
    fn from(value: Failure) -> Self {
        Self::Project(value)
    }
}

#[derive(PartialEq, Eq)]
struct Work {
    jobs: Vec<u64>,
    streams: u8,
}
impl Work {
    fn counts(&self) -> [u8; 2] {
        [self.jobs.len() as u8, self.streams]
    }
}
pub(super) struct Plan {
    intent: Intent,
    id: u64,
    token: u64,
    seq: u64,
    generation: u64,
    endpoint: String,
    issued: Instant,
    work: Option<Work>,
    project: Option<Review>,
}

impl Plan {
    fn validate<E: Engine>(&self, run: &Runtime<E>, token: u64) -> Result<(), Code> {
        run.check()?;
        if token != self.token
            || self.seq != run.book.seq
            || self.generation != run.book.generation
            || self.issued.elapsed() >= Duration::from_secs(180)
            || self.endpoint != run.engine.endpoint_epoch()?
        {
            return Err(Code::Conflict);
        }
        Ok(())
    }
}

impl<E: Engine> Runtime<E> {
    fn active_work(&self, r: &Resource) -> Result<Option<Work>, Code> {
        match self.engine.measure(r) {
            Ok(sample) => {
                let mut jobs = sample.jobs;
                jobs.sort_unstable();
                Ok(Some(Work {
                    jobs,
                    streams: sample.streams,
                }))
            }
            Err(Code::Unavailable) => Ok(None),
            Err(code) => Err(code),
        }
    }
    pub(super) fn counts(&self, id: u64) -> Option<[u8; 2]> {
        let r = self.book.get(id).ok()?;
        matches!(r.phase, Phase::Running | Phase::Restarted)
            .then(|| self.active_work(r).ok().flatten().map(|w| w.counts()))
            .flatten()
    }

    fn stopping(&self, id: u64) -> Result<Option<Work>, Code> {
        let r = self.book.get(id)?;
        if !matches!(r.phase, Phase::Running | Phase::Restarted)
            || !self.engine.volume(r)?
            || !matches!(self.engine.observe(r)?,Observed::Running(s) if Some(&s)==r.started.as_ref())
        {
            return Err(Code::SnapshotRequired);
        }
        self.active_work(r)
    }

    pub(super) fn review_wizard(
        &mut self,
        op: Op,
        pick: impl FnOnce(bool) -> Result<Grant, Failure>,
        pulse: &mut dyn FnMut(usize) -> Result<(), Failure>,
    ) -> Result<Page, Fault> {
        let old = self.wizard.take();
        self.check()?;
        let (mut plan, index) = match op {
            Op::Review { intent } => {
                let endpoint = self.engine.endpoint_epoch()?;
                let (id, work, project) = match intent {
                    Intent::Create {
                        name,
                        template,
                        profile,
                        project,
                    } => {
                        if self.engine.remote() && (profile != 0 || template != Template::Dev) {
                            return Err(Code::Denied.into());
                        }
                        self.book.check_slot(name, template, profile)?;
                        let id = random()?;
                        if self.book.get(id).is_ok() {
                            return Err(Code::Conflict.into());
                        }
                        let copy = project
                            .map(|hidden| Review::project(id, hidden, pick(true)?, pulse))
                            .transpose()?;
                        (id, None, copy)
                    }
                    Intent::Stop { id } => (id, self.stopping(id)?, None),
                };
                (
                    Plan {
                        intent,
                        id,
                        token: random()?,
                        seq: self.book.seq,
                        generation: self.book.generation,
                        endpoint,
                        issued: Instant::now(),
                        work,
                        project,
                    },
                    0,
                )
            }
            Op::Select { token, index } => {
                let plan = old.ok_or(Code::Conflict)?;
                plan.validate(self, token)?;
                if plan.project.is_none() {
                    return Err(Code::Denied.into());
                }
                (plan, index)
            }
            Op::Confirm { .. } | Op::Cancel => return Err(Code::Denied.into()),
        };
        let revision = match plan.intent {
            Intent::Create { profile, .. } => profile,
            Intent::Stop { id } => self.book.get(id)?.profile,
        };
        let profile = self
            .book
            .profile(revision)
            .map_err(|_| Code::InvalidConfig)?;
        let page = Page {
            intent: plan.intent,
            id: plan.id,
            token: plan.token,
            route: profile.route(),
            egress: profile.egress,
            work: plan.work.as_ref().map(Work::counts),
            project: plan
                .project
                .as_mut()
                .map(|review| review.project_entry(index))
                .transpose()?,
        };
        self.wizard = Some(plan);
        Ok(page)
    }

    // Consume before any engine call. A failed or uncertain admission must
    // never retry creation or copy into an existing sandbox.
    pub(super) fn approve_wizard(
        &mut self,
        id: u64,
        token: u64,
    ) -> Result<(Action, Option<Review>), Fault> {
        let plan = self.wizard.take().ok_or(Code::Conflict)?;
        plan.validate(self, token)?;
        if plan.id != id {
            return Err(Code::Denied.into());
        }
        let action = match plan.intent {
            Intent::Create {
                name,
                template,
                profile,
                ..
            } => {
                self.book.check_slot(name, template, profile)?;
                if self.book.get(id).is_ok() {
                    return Err(Code::Conflict.into());
                }
                if let Some(ref copy) = plan.project {
                    copy.validate_project()?;
                }
                Action::Create {
                    id,
                    name,
                    template,
                    profile,
                }
            }
            Intent::Stop { id } => {
                if self.stopping(id)? != plan.work {
                    return Err(Code::Conflict.into());
                }
                Action::Stop { id }
            }
        };
        Ok((action, plan.project))
    }

    pub(super) fn publish_project(&mut self, review: Review) -> Result<(), Failure> {
        let token = review.validate_project()?;
        self.review = Some(review);
        self.files(
            Files::Commit {
                token,
                save_copy: false,
            },
            &mut |_| Ok(()),
            |_| Err(Failure::Rejected),
        )?;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::local::tests::Fake;
    use std::fs;
    fn intent(project: Option<bool>) -> Intent {
        Intent::Create {
            name: Workspace::Studio,
            template: Template::Dev,
            profile: 0,
            project,
        }
    }
    fn review(run: &mut Runtime<Fake>, intent: Intent) -> Page {
        run.review_wizard(Op::Review { intent }, |_| unreachable!(), &mut |_| Ok(()))
            .unwrap()
    }
    #[test]
    fn review_is_single_use_and_bound_to_host_journal_and_selection() {
        let dir = tempfile::tempdir().unwrap();
        let mut run = Runtime::open(&dir.path().join("state"), Fake::default()).unwrap();
        let p = review(&mut run, intent(None));
        assert!(run.approve_wizard(p.id ^ 1, p.token).is_err());
        assert!(run.approve_wizard(p.id, p.token).is_err());
        let p = review(&mut run, intent(None));
        let other = review(&mut run, intent(None));
        assert!(run.approve_wizard(other.id, p.token).is_err());
        let p = review(&mut run, intent(None));
        run.wizard.as_mut().unwrap().issued -= Duration::from_secs(181);
        assert!(run.approve_wizard(p.id, p.token).is_err());
        let p = review(&mut run, intent(None));
        run.wizard.as_mut().unwrap().endpoint.push_str("-old");
        assert!(run.approve_wizard(p.id, p.token).is_err());
        let p = review(&mut run, intent(None));
        run.wizard.as_mut().unwrap().seq += 1;
        assert!(run.approve_wizard(p.id, p.token).is_err());
        let p = review(&mut run, intent(None));
        run.wizard.as_mut().unwrap().generation ^= 1;
        assert!(run.approve_wizard(p.id, p.token).is_err());
        assert!(run.book.items.is_empty());
        let p = review(&mut run, intent(None));
        let action = run.approve_wizard(p.id, p.token).unwrap().0;
        run.apply(action).unwrap();
        assert!(run.approve_wizard(p.id, p.token).is_err());
        assert_eq!(run.book.items.len(), 1);
    }
    #[test]
    fn stop_requires_the_same_live_work_even_when_counts_match() {
        let dir = tempfile::tempdir().unwrap();
        let mut run = Runtime::open(&dir.path().join("state"), Fake::default()).unwrap();
        let p = review(&mut run, intent(None));
        let id = p.id;
        let action = run.approve_wizard(id, p.token).unwrap().0;
        run.apply(action).unwrap();
        run.engine.measured_jobs = Some(vec![19, 42]);
        let p = review(&mut run, Intent::Stop { id });
        assert_eq!(p.work, Some([2, 0]));
        run.engine.measured_jobs = Some(vec![19, 59]);
        assert!(matches!(
            run.approve_wizard(id, p.token),
            Err(Fault::Runtime(Code::Conflict))
        ));
        assert_eq!(run.book.get(id).unwrap().phase, Phase::Running);
        let p = review(&mut run, Intent::Stop { id });
        run.engine.measured_jobs = None;
        assert!(run.approve_wizard(id, p.token).is_err());
        let p = review(&mut run, Intent::Stop { id });
        let action = run.approve_wizard(id, p.token).unwrap().0;
        run.apply(action).unwrap();
        assert_eq!(run.book.get(id).unwrap().phase, Phase::Stopped);
    }

    #[test]
    fn project_review_never_executes_or_copies_before_confirmation() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().canonicalize().unwrap();
        let mut run = Runtime::open(&root.join("state"), Fake::default()).unwrap();
        let folder = root.join("source");
        fs::create_dir(&folder).unwrap();
        fs::write(folder.join("script.sh"), "echo CONTENT-CANARY").unwrap();
        fs::write(folder.join(".env"), "SOURCE-SECRET").unwrap();
        let op = Op::Review {
            intent: intent(Some(false)),
        };
        let denied = run.review_wizard(op, |_| Err(Failure::Cancelled), &mut |_| Ok(()));
        assert!(matches!(denied, Err(Fault::Project(Failure::Cancelled))));
        let pick = |import: bool| {
            assert!(import);
            Grant::open(folder.clone())
        };
        let page = run.review_wizard(op, pick, &mut |_| Ok(())).unwrap();
        let p = page.project.as_ref().unwrap();
        assert_eq!((p.files, p.skipped, p.count), (1, 1, 2));
        let selected = run
            .review_wizard(
                Op::Select {
                    token: page.token,
                    index: 1,
                },
                |_| unreachable!(),
                &mut |_| Ok(()),
            )
            .unwrap();
        let wire = serde_json::to_string(&selected).unwrap();
        assert!(
            wire.contains("script.sh")
                && !wire.contains("CONTENT-CANARY")
                && !wire.contains("SOURCE-SECRET")
        );
        fs::rename(&folder, root.join("old")).unwrap();
        fs::create_dir(&folder).unwrap();
        assert!(run.approve_wizard(page.id, page.token).is_err());
        assert!(run.book.items.is_empty());
        assert_eq!(
            fs::read_to_string(root.join("old/script.sh")).unwrap(),
            "echo CONTENT-CANARY"
        );
    }
}
