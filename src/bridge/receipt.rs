use super::*;

/// The worker holds a newly created child until the host verifies and
/// acknowledges it. Focused windows need no hand-off or observation.
pub(super) enum Issued {
    Existing {
        pid: u32,
        created: u64,
        focused: bool,
    },
    Created {
        child: std::process::Child,
        created: u64,
    },
}
impl Issued {
    pub fn send(self, pipe: &mut Pipe, deadline: Instant) -> Result<Option<(u32, u64)>> {
        let (pid, created, focused, reused) = match &self {
            Self::Existing {
                pid,
                created,
                focused,
            } => (*pid, *created, *focused, true),
            Self::Created { child, created } => (child.id(), *created, false, false),
        };
        pipe.send(
            &json!({"ok":true,"pid":pid,"created":created,"focused":focused,"reused":reused}),
            deadline,
        )?;
        if focused {
            return Ok(None);
        }
        let mut ack = [0];
        pipe.read(&mut ack, Some(deadline))?;
        ensure!(ack == [1]);
        drop(self);
        Ok(Some((pid, created)))
    }
}

#[derive(Debug, Eq, PartialEq)]
pub(super) enum Receipt {
    Elevation(u32),
    Rejected(String),
    Focused {
        pid: u32,
        created: u64,
    },
    AwaitVerification {
        pid: u32,
        created: u64,
        reused: bool,
    },
}
impl Receipt {
    pub fn decode(msg: &Json, reuse: bool) -> Result<Self> {
        if !msg["ok"].as_bool().context("Missing launch result")? {
            let code = number(msg, "code", 0);
            return Ok(match code {
                740 => Self::Elevation(740),
                50 => Self::Rejected(
                    "Windows 不支持此启动请求（50）。请检查程序兼容性和启动方式。".to_owned(),
                ),
                _ => Self::Rejected(fstr(msg, "error")),
            });
        }
        let pid = msg["pid"]
            .as_u64()
            .and_then(|n| u32::try_from(n).ok())
            .filter(|n| *n != 0)
            .context("Missing process ID")?;
        let created = msg["created"]
            .as_u64()
            .filter(|n| *n != 0)
            .context("程序已创建，分身或进程已改变。")?;
        let reused = msg["reused"] == true;
        ensure!(!reused || reuse, "Unexpected window reuse");
        if msg["focused"] == true {
            ensure!(reused, "分身已改变");
            Ok(Self::Focused { pid, created })
        } else {
            Ok(Self::AwaitVerification {
                pid,
                created,
                reused,
            })
        }
    }
    pub fn confirm<G>(
        self,
        mut watch: Option<Watch>,
        current: impl FnOnce(u32) -> Result<bool>,
        open: impl FnOnce(u32) -> Result<(G, u64)>,
        ack: impl FnOnce() -> Result<()>,
    ) -> Result<Started> {
        Ok(match self {
            Self::Elevation(code) => Started::Elevation(code),
            Self::Rejected(msg) => Started::Rejected(msg),
            Self::Focused { pid, created } => {
                let (_handle, actual) = open(pid)?;
                ensure!(actual == created && current(pid)?, "分身或进程已改变");
                Started::Focused(pid)
            }
            Self::AwaitVerification {
                pid,
                created,
                reused,
            } => {
                let (_handle, actual) = open(pid)?;
                ensure!(
                    actual == created && current(pid)?,
                    "程序已创建，分身或进程已改变。"
                );
                if let Some(w) = &mut watch {
                    w.reused = reused;
                }
                ack()?;
                Started::Process(pid, watch)
            }
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn only_matching_process_receipts_are_acknowledged() -> Result<()> {
        for (created, current) in [(4, true), (5, false), (5, true)] {
            let reply = Receipt::decode(&json!({"ok":true,"created":5,"pid":9}), false)?;
            let mut sent = 0;
            let result = reply.confirm(
                None,
                |pid| Ok(pid == 9 && current),
                |_| Ok(((), created)),
                || {
                    sent += 1;
                    Ok(())
                },
            );
            assert_eq!(result.is_ok(), created == 5 && current);
            assert_eq!(sent, usize::from(result.is_ok()));
        }
        let focus = json!({"ok":true,"pid":9,"created":5,"focused":true,"reused":true});
        assert!(Receipt::decode(&focus, false).is_err());
        let start = Receipt::decode(&focus, true)?.confirm::<()>(
            None,
            |_| Ok(true),
            |_| Ok(((), 5)),
            || panic!(),
        )?;
        assert!(matches!(start, Started::Focused(9)));
        for bad in [
            json!({"ok":true,"pid":9}),
            json!({"ok":true,"pid":-1,"created":5}),
        ] {
            assert!(Receipt::decode(&bad, true).is_err());
        }
        Ok(())
    }
    #[test]
    fn focused_receipts_require_the_same_process_without_an_ack() -> Result<()> {
        let reply = json!({"ok":true,"pid":9,"created":7,"reused":true,"focused":true});
        for (created, current) in [(6, true), (7, false), (7, true)] {
            let result = Receipt::decode(&reply, true)?.confirm(
                None,
                |_| Ok(current),
                |_| Ok(((), created)),
                || panic!("unexpected ACK"),
            );
            assert_eq!(
                matches!(result, Ok(Started::Focused(9))),
                created == 7 && current
            );
        }
        assert!(Receipt::decode(&json!({"ok":true,"pid":9,"focused":true}), true).is_err());
        assert!(
            Receipt::decode(&json!({"ok":true,"created":7,"pid":9,"reused":true}), false).is_err()
        );
        assert!(Receipt::decode(&json!({"pid":9,"code":740}), false).is_err());
        Ok(())
    }
    #[test]
    fn only_error_740_is_eligible_for_elevation() -> Result<()> {
        for code in [50, 5, 0, 740] {
            let reply = Receipt::decode(&json!({"ok":false,"code":code,"error":"rejected"}), true)?;
            let result = reply.confirm::<()>(None, |_| panic!(), |_| panic!(), || panic!())?;
            assert_eq!(matches!(result, Started::Elevation(740)), code == 740);
            assert_eq!(matches!(result, Started::Rejected(_)), code != 740);
        }
        Ok(())
    }
}
