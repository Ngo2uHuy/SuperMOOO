use crate::{
    cancellation::{Cancellation, Cancelled},
    resources::RuntimeResources,
};
use std::{
    collections::{BTreeMap, VecDeque},
    ffi::OsString,
    future::Future,
    path::PathBuf,
    pin::Pin,
    process::Stdio,
    sync::Arc,
};
use supermooo_core::AppResult;
use tokio::{
    io::{AsyncRead, AsyncReadExt},
    process::Command,
};

pub type LineSink = Arc<dyn Fn(&str) + Send + Sync>;
pub type StdinWriter = Box<
    dyn FnOnce(tokio::process::ChildStdin) -> Pin<Box<dyn Future<Output = AppResult<()>> + Send>>
        + Send,
>;

pub struct ProcessSpec {
    pub executable: PathBuf,
    pub arguments: Vec<OsString>,
    pub working_directory: Option<PathBuf>,
    pub environment: BTreeMap<String, String>,
    pub heavy: bool,
    pub capture_stdout: bool,
}

impl ProcessSpec {
    pub fn new(
        executable: PathBuf,
        arguments: impl IntoIterator<Item = impl Into<OsString>>,
    ) -> Self {
        Self {
            executable,
            arguments: arguments.into_iter().map(Into::into).collect(),
            working_directory: None,
            environment: BTreeMap::new(),
            heavy: false,
            capture_stdout: false,
        }
    }
}

#[derive(Debug)]
pub struct ProcessResult {
    pub exit_code: i32,
    pub stdout: String,
    pub output_tail: Vec<String>,
}

pub async fn run(
    spec: ProcessSpec,
    sink: Option<LineSink>,
    cancel: &Cancellation,
    resources: Option<&RuntimeResources>,
) -> AppResult<ProcessResult> {
    run_with_stdin(spec, sink, cancel, resources, None).await
}

pub async fn run_with_stdin(
    spec: ProcessSpec,
    sink: Option<LineSink>,
    cancel: &Cancellation,
    resources: Option<&RuntimeResources>,
    input: Option<StdinWriter>,
) -> AppResult<ProcessResult> {
    cancel.check()?;
    let mut command = Command::new(&spec.executable);
    command
        .args(&spec.arguments)
        .envs(&spec.environment)
        .stdin(if input.is_some() {
            Stdio::piped()
        } else {
            Stdio::null()
        })
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .kill_on_drop(true);
    if let Some(directory) = &spec.working_directory {
        command.current_dir(directory);
    }
    #[cfg(windows)]
    command.creation_flags(0x0800_0000 | if spec.heavy { 0x0000_4000 } else { 0 });
    let mut child = command.spawn()?;
    #[cfg(windows)]
    let tree = match native::ProcessTree::attach(&child) {
        Ok(tree) => tree,
        Err(error) => {
            child.kill().await?;
            return Err(error);
        }
    };
    let _tracked = if spec.heavy {
        resources.map(RuntimeResources::track_process)
    } else {
        None
    };
    let stdout = child
        .stdout
        .take()
        .ok_or("Không đọc được stdout của tiến trình.")?;
    let stderr = child
        .stderr
        .take()
        .ok_or("Không đọc được stderr của tiến trình.")?;
    let out = tokio::spawn(read_stream(stdout, spec.capture_stdout, sink.clone()));
    let err = tokio::spawn(read_stream(stderr, false, sink));
    let mut stdin = input.map(|writer| {
        let pipe = child.stdin.take().expect("stdin piped");
        writer(pipe)
    });
    let status = loop {
        tokio::select! {
        status = child.wait() => break status?,
        result = async { stdin.as_mut().expect("stdin branch").await }, if stdin.is_some() => {
            stdin = None;
            if let Err(error) = result {
                if error.downcast_ref::<std::io::Error>().is_some_and(|e| e.kind() == std::io::ErrorKind::BrokenPipe) {
                    // Lấy mã lỗi và log gốc từ tiến trình đã đóng pipe.
                    continue;
                }
                #[cfg(windows)]
                drop(tree);
                child.kill().await?;
                out.abort();
                err.abort();
                return Err(error);
            }
        }
        _ = cancel.cancelled() => {
            #[cfg(windows)]
            drop(tree);
            let result = child.kill().await;
            out.abort();
            err.abort();
            result?;
            return Err(Cancelled.into());
        }
        }
    };
    drop(stdin);
    #[cfg(windows)]
    drop(tree);
    let (stdout, mut output_tail) = out.await??;
    let (_, stderr_tail) = err.await??;
    output_tail.extend(stderr_tail);
    let skip = output_tail.len().saturating_sub(200);
    output_tail.drain(..skip);
    cancel.check()?;
    Ok(ProcessResult {
        exit_code: status.code().unwrap_or(-1),
        stdout,
        output_tail,
    })
}

async fn read_stream(
    mut stream: impl AsyncRead + Unpin,
    capture: bool,
    sink: Option<LineSink>,
) -> AppResult<(String, Vec<String>)> {
    let mut chunk = [0; 8192];
    let mut line = Vec::new();
    let mut captured = Vec::new();
    let mut truncated = false;
    let mut tail = VecDeque::new();
    loop {
        let len = stream.read(&mut chunk).await?;
        if len == 0 {
            break;
        }
        if capture {
            if captured.len() + len <= 4 * 1024 * 1024 {
                captured.extend_from_slice(&chunk[..len]);
            } else {
                truncated = true;
            }
        }
        for &byte in &chunk[..len] {
            if byte == b'\n' || byte == b'\r' || line.len() >= 16_384 {
                emit_line(&mut line, &mut tail, &sink);
            }
            if byte != b'\n' && byte != b'\r' {
                line.push(byte);
            }
        }
    }
    emit_line(&mut line, &mut tail, &sink);
    if truncated {
        return Err("Đầu ra tiến trình vượt giới hạn 4 MB.".into());
    }
    Ok((String::from_utf8_lossy(&captured).into_owned(), tail.into()))
}

fn emit_line(line: &mut Vec<u8>, tail: &mut VecDeque<String>, sink: &Option<LineSink>) {
    if line.is_empty() {
        return;
    }
    let value = String::from_utf8_lossy(line).into_owned();
    if let Some(sink) = sink {
        sink(&value);
    }
    if tail.len() == 100 {
        tail.pop_front();
    }
    tail.push_back(value);
    line.clear();
}

#[cfg(windows)]
pub use native::ProcessTree;

#[cfg(windows)]
#[allow(unsafe_code)]
mod native {
    use super::*;
    use std::{mem::size_of, ptr};
    use windows_sys::Win32::{
        Foundation::CloseHandle,
        System::JobObjects::{
            AssignProcessToJobObject, CreateJobObjectW, JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE,
            JOBOBJECT_BASIC_ACCOUNTING_INFORMATION, JOBOBJECT_EXTENDED_LIMIT_INFORMATION,
            JobObjectBasicAccountingInformation, JobObjectExtendedLimitInformation,
            QueryInformationJobObject, SetInformationJobObject, TerminateJobObject,
        },
    };

    pub struct ProcessTree(usize);
    impl ProcessTree {
        pub fn attach(child: &tokio::process::Child) -> AppResult<Self> {
            // Job Object chỉ chứa tiến trình vừa tự khởi động và con của nó.
            unsafe {
                let job = CreateJobObjectW(ptr::null(), ptr::null());
                if job.is_null() {
                    return Err(std::io::Error::last_os_error().into());
                }
                let guard = Self(job as usize);
                let mut limits = JOBOBJECT_EXTENDED_LIMIT_INFORMATION::default();
                limits.BasicLimitInformation.LimitFlags = JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE;
                if SetInformationJobObject(
                    job,
                    JobObjectExtendedLimitInformation,
                    ptr::from_ref(&limits).cast(),
                    size_of::<JOBOBJECT_EXTENDED_LIMIT_INFORMATION>() as u32,
                ) == 0
                {
                    return Err(std::io::Error::last_os_error().into());
                }
                let process = child
                    .raw_handle()
                    .ok_or("Tiến trình đã thoát trước khi được theo dõi.")?;
                if AssignProcessToJobObject(job, process) == 0 {
                    return Err(std::io::Error::last_os_error().into());
                }
                Ok(guard)
            }
        }

        pub async fn stop(&self) -> AppResult<()> {
            if unsafe { TerminateJobObject(self.0 as _, 1) } == 0 {
                return Err(std::io::Error::last_os_error().into());
            }
            tokio::time::timeout(std::time::Duration::from_secs(5), async {
                loop {
                    let mut info = JOBOBJECT_BASIC_ACCOUNTING_INFORMATION::default();
                    let ok = unsafe {
                        QueryInformationJobObject(
                            self.0 as _,
                            JobObjectBasicAccountingInformation,
                            ptr::from_mut(&mut info).cast(),
                            size_of::<JOBOBJECT_BASIC_ACCOUNTING_INFORMATION>() as u32,
                            ptr::null_mut(),
                        )
                    };
                    if ok == 0 {
                        return Err(std::io::Error::last_os_error().into());
                    }
                    if info.ActiveProcesses == 0 {
                        return Ok(());
                    }
                    tokio::time::sleep(std::time::Duration::from_millis(20)).await;
                }
            })
            .await?
        }
    }
    impl Drop for ProcessTree {
        fn drop(&mut self) {
            // Đóng job kết thúc đúng cây tiến trình sở hữu bởi lần chạy này.
            unsafe {
                CloseHandle(self.0 as _);
            }
        }
    }
}
