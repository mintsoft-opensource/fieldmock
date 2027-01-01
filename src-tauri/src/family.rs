//! AI CLI 는 npm 껍데기나 셸이 진짜 프로그램을 다시 띄우는 일이 많다. 그 자손까지 함께 끝낸다.

use std::process::ExitStatus;

use tokio::process::{Child, Command};

pub struct Family {
    pub child: Child,
    group: group::Group,
}

impl Family {
    pub fn spawn(command: &mut Command) -> std::io::Result<Self> {
        group::prepare(command);
        let child = command.kill_on_drop(true).spawn()?;
        let group = group::Group::of(&child);
        Ok(Family { child, group })
    }

    /// 껍데기가 끝나기를 기다린다. 남은 자손은 끝낸다
    pub async fn wait(&mut self) -> std::io::Result<ExitStatus> {
        let status = self.child.wait().await;
        self.group.end();
        status
    }

    pub fn is_running(&mut self) -> bool {
        let running = matches!(self.child.try_wait(), Ok(None));
        if !running {
            self.group.end();
        }
        running
    }
}

impl Drop for Family {
    fn drop(&mut self) {
        self.group.end();
    }
}

pub use group::end_all;

#[cfg(unix)]
mod group {
    use std::collections::HashSet;
    use std::sync::Mutex;

    use tokio::process::{Child, Command};

    static RUNNING: Mutex<Option<HashSet<u32>>> = Mutex::new(None);

    /// 끝낸 뒤에는 비운다. 끝난 그룹의 번호는 다른 프로그램이 다시 쓸 수 있다
    pub struct Group(Option<u32>);

    pub fn prepare(command: &mut Command) {
        command.process_group(0);
    }

    impl Group {
        pub fn of(child: &Child) -> Self {
            let id = child.id();
            RUNNING.lock().unwrap().get_or_insert_default().extend(id);
            Group(id)
        }

        pub fn end(&mut self) {
            let Some(id) = self.0.take() else { return };
            if RUNNING.lock().unwrap().as_mut().is_some_and(|running| running.remove(&id)) {
                kill(id);
            }
        }
    }

    /// 앱을 끌 때 남은 것을 모두 끝낸다
    pub fn end_all() {
        for id in RUNNING.lock().unwrap().take().into_iter().flatten() {
            kill(id);
        }
    }

    fn kill(id: u32) {
        // SAFETY: 포인터를 넘기지 않는다. 그룹이 없으면 오류만 돌아온다
        unsafe { libc::killpg(id as i32, libc::SIGKILL) };
    }
}

#[cfg(windows)]
mod group {
    use std::ptr::null;

    use tokio::process::{Child, Command};
    use windows_sys::Win32::Foundation::{CloseHandle, HANDLE};
    use windows_sys::Win32::System::JobObjects::{
        AssignProcessToJobObject, CreateJobObjectW, JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE, JOBOBJECT_EXTENDED_LIMIT_INFORMATION,
        JobObjectExtendedLimitInformation, SetInformationJobObject,
    };

    /// 닫으면 안의 프로세스가 모두 끝나는 작업. 앱이 꺼지면 윈도우가 닫는다
    pub struct Group(Option<HANDLE>);

    // SAFETY: 작업의 핸들은 어느 스레드에서나 쓸 수 있다
    unsafe impl Send for Group {}
    unsafe impl Sync for Group {}

    pub fn prepare(command: &mut Command) {
        command.creation_flags(0x0800_0000); // CREATE_NO_WINDOW
    }

    impl Group {
        pub fn of(child: &Child) -> Self {
            let Some(process) = child.raw_handle() else { return Group(None) };
            let mut limits = JOBOBJECT_EXTENDED_LIMIT_INFORMATION::default();
            limits.BasicLimitInformation.LimitFlags = JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE;
            // SAFETY: `limits` 는 부르는 동안 살아 있고 크기를 맞게 넘긴다. `process` 는 `child` 가 쥐고 있다
            unsafe {
                let job = CreateJobObjectW(null(), null());
                if job.is_null() {
                    return Group(None);
                }
                SetInformationJobObject(
                    job,
                    JobObjectExtendedLimitInformation,
                    (&raw const limits).cast(),
                    size_of_val(&limits) as u32,
                );
                AssignProcessToJobObject(job, process);
                Group(Some(job))
            }
        }

        pub fn end(&mut self) {
            if let Some(job) = self.0.take() {
                // SAFETY: 한 번만 닫는다
                unsafe { CloseHandle(job) };
            }
        }
    }

    pub fn end_all() {}
}

#[cfg(all(test, unix))]
mod tests {
    use std::process::Stdio;
    use std::time::Duration;

    use tokio::io::{AsyncBufReadExt, AsyncReadExt, BufReader};

    use super::*;

    #[tokio::test]
    async fn a_grandchild_ends_with_the_family() {
        let mut command = Command::new("sh");
        command.args(["-c", "sleep 60 & echo $!; wait"]).stdout(Stdio::piped());
        let mut family = Family::spawn(&mut command).unwrap();
        let mut output = BufReader::new(family.child.stdout.take().unwrap());
        let mut line = String::new();
        output.read_line(&mut line).await.unwrap();
        assert!(line.trim().parse::<u32>().is_ok());
        drop(family);
        // 손자도 같은 출력을 쥐고 있어, 끝나야 닫힌다
        let end = tokio::time::timeout(Duration::from_secs(5), output.read_to_string(&mut line)).await;
        assert!(end.is_ok(), "the grandchild is still running");
    }

    #[tokio::test]
    async fn a_grandchild_ends_when_only_the_wrapper_has_ended() {
        let mut command = Command::new("sh");
        command.args(["-c", "sleep 60 & exit 3"]).stdout(Stdio::piped());
        let mut family = Family::spawn(&mut command).unwrap();
        let mut output = family.child.stdout.take().unwrap();
        assert_eq!(family.wait().await.unwrap().code(), Some(3));
        let end = tokio::time::timeout(Duration::from_secs(5), output.read_to_end(&mut Vec::new())).await;
        assert!(end.is_ok(), "the grandchild is still running");
    }
}
