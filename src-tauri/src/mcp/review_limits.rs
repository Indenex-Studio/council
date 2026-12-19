//! Offline Git verifier budgets. Preflight both zlib streams and the sizes
//! encoded in Git delta programs before letting index-pack resolve any delta.
use anyhow::{ensure, Context, Result};
use flate2::bufread::ZlibDecoder;
use std::io::{ErrorKind, Read};
use std::os::unix::{io::AsRawFd, process::CommandExt};
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

const MIB: usize = 1024 * 1024;
const OBJECT: usize = 64 * MIB;

pub(super) struct Budget(Instant);

impl Budget {
    pub fn new() -> Self {
        Self(Instant::now() + Duration::from_secs(30))
    }

    pub fn check(&self) -> Result<()> {
        ensure!(Instant::now() < self.0, "review verification timed out");
        Ok(())
    }

    pub fn run(&self, cmd: &mut Command) -> Result<Vec<u8>> {
        self.check()?;
        let deadline = self.0.min(Instant::now() + Duration::from_secs(10));
        cmd.process_group(0).stdout(Stdio::piped()).stderr(Stdio::null());
        // Only async-signal-safe system calls between fork and exec.
        unsafe {
            cmd.pre_exec(|| {
                for (kind, cap) in [
                    (libc::RLIMIT_AS, 512 * MIB),
                    (libc::RLIMIT_FSIZE, 256 * MIB),
                    (libc::RLIMIT_CPU, 10),
                ] {
                    let mut lim = libc::rlimit { rlim_cur: 0, rlim_max: 0 };
                    if libc::getrlimit(kind, &mut lim) != 0 {
                        return Err(std::io::Error::last_os_error());
                    }
                    lim.rlim_cur = lim.rlim_cur.min(cap as libc::rlim_t);
                    lim.rlim_max = lim.rlim_cur;
                    if libc::setrlimit(kind, &lim) != 0 {
                        return Err(std::io::Error::last_os_error());
                    }
                }
                Ok(())
            });
        }
        let mut child = cmd.spawn()?;
        let mut pipe = child.stdout.take().context("missing Git output")?;
        let result = (|| -> Result<Vec<u8>> {
            // The pipe is ours. Never wait indefinitely for output or EOF.
            if unsafe { libc::fcntl(pipe.as_raw_fd(), libc::F_SETFL, libc::O_NONBLOCK) } < 0 {
                return Err(std::io::Error::last_os_error().into());
            }
            let mut output = Vec::new();
            let mut buf = [0u8; 32768];
            loop {
                ensure!(Instant::now() < deadline, "Git verification timed out");
                match pipe.read(&mut buf) {
                    Ok(0) => {
                        if let Some(status) = child.try_wait()? {
                            ensure!(status.success(), "Git rejected the review snapshot");
                            return Ok(output);
                        }
                    }
                    Ok(n) => {
                        ensure!(output.len() + n <= 4 * MIB, "excessive Git output");
                        output.extend_from_slice(&buf[..n]);
                        continue;
                    }
                    Err(e) if e.kind() == ErrorKind::WouldBlock => {}
                    Err(e) => return Err(e.into()),
                }
                std::thread::sleep(Duration::from_millis(2));
            }
        })();
        if result.is_err() && !matches!(child.try_wait(), Ok(Some(_))) {
            // The unreaped leader owns this process group.
            unsafe { libc::kill(-(child.id() as i32), libc::SIGKILL); }
            let _ = child.wait();
        }
        result
    }

    pub fn pack(&self, pack: &[u8]) -> Result<()> {
        ensure!((32..=4*MIB).contains(&pack.len()) && pack.starts_with(b"PACK")
            && matches!(u32::from_be_bytes(pack[4..8].try_into()?), 2 | 3), "invalid pack");
        let count = u32::from_be_bytes(pack[8..12].try_into()?);
        ensure!((1..=50000).contains(&count), "excessive or empty pack");
        let mut input = &pack[12..pack.len()-20]; // Git checks the SHA-1 trailer.
        let mut remaining = 128 * MIB;
        let mut buf = [0u8; 16384];
        for _ in 0..count {
            self.check()?;
            let first = byte(&mut input)?;
            let kind = (first >> 4) & 7;
            let size = length(&mut input, first, 4)?;
            remaining = remaining.checked_sub(size).context("pack expansion limit")?;
            match kind {
                1..=4 => {}
                6 => {
                    for i in 0..10 {
                        if byte(&mut input)? < 128 { break }
                        ensure!(i < 9, "invalid delta offset");
                    }
                }
                7 => input = input.get(20..).context("missing delta base")?,
                _ => anyhow::bail!("invalid pack object type"),
            }
            let mut decoder = ZlibDecoder::new(input);
            let mut prefix = Vec::with_capacity(16);
            let mut inflated = 0;
            loop {
                self.check()?;
                let n = decoder.read(&mut buf)?;
                if n == 0 { break }
                inflated += n;
                ensure!(inflated <= size, "oversized zlib stream");
                prefix.extend_from_slice(&buf[..n.min(16-prefix.len())]);
            }
            ensure!(inflated == size, "truncated pack object");
            input = decoder.into_inner();
            if kind >= 6 {
                let mut header = prefix.as_slice();
                for result in [false, true] {
                    let first = byte(&mut header)?;
                    let n = length(&mut header, first, 7)?;
                    if result {
                        remaining = remaining.checked_sub(n).context("delta expansion limit")?;
                    }
                }
            }
        }
        ensure!(input.is_empty(), "trailing pack data");
        self.check()
    }
}

fn byte(input: &mut &[u8]) -> Result<u8> {
    let (&value, rest) = input.split_first().context("truncated pack header")?;
    *input = rest;
    Ok(value)
}

fn length(input: &mut &[u8], mut b: u8, mut shift: u32) -> Result<usize> {
    let mut n = (b as u64) & ((1 << shift) - 1);
    while b >= 128 {
        ensure!(shift <= 26, "excessive pack length");
        b = byte(input)?;
        n |= ((b & 127) as u64) << shift;
        shift += 7;
    }
    ensure!(n <= OBJECT as u64, "object expansion limit");
    Ok(n as usize)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write;

    #[test]
    fn small_delta_cannot_claim_unbounded_output() -> Result<()> {
        let mut pack = b"PACK\0\0\0\x02\0\0\0\x01\x75".to_vec();
        pack.extend([0;20]);
        let mut encoder = flate2::write::ZlibEncoder::new(pack, Default::default());
        encoder.write_all(&[1, 0x81, 0x80, 0x80, 0x20])?; // 64 MiB + 1
        let mut pack = encoder.finish()?;
        pack.extend([0;20]);
        assert!(Budget::new().pack(&pack).unwrap_err().to_string().contains("object expansion"));
        pack[8..12].copy_from_slice(&50001u32.to_be_bytes());
        assert!(Budget::new().pack(&pack).unwrap_err().to_string().contains("excessive"));
        Ok(())
    }

    #[test]
    fn delta_results_share_one_expansion_budget() -> Result<()> {
        let mut pack = b"PACK\0\0\0\x02\0\0\0\x02".to_vec();
        for _ in 0..2 {
            pack.push(0x75);
            pack.extend([0;20]);
            let mut encoder = flate2::write::ZlibEncoder::new(pack, Default::default());
            encoder.write_all(&[1, 0x80, 0x80, 0x80, 0x20])?; // 64 MiB
            pack = encoder.finish()?;
        }
        pack.extend([0;20]);
        assert!(Budget::new().pack(&pack).unwrap_err().to_string().contains("delta expansion"));
        Ok(())
    }

    #[test]
    fn silent_process_times_out() {
        let budget = Budget(Instant::now() + Duration::from_millis(50));
        let err = budget.run(Command::new("sleep").arg("10")).unwrap_err();
        assert!(err.to_string().contains("timed out"));
    }
}
