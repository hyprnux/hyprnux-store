//! The build account's seccomp filter and rlimits
//! (`docs/privileged-helper.md` section 9.3, "Dropping to `aurbuild`"),
//! as data: the classic BPF program the stage installs in each child it
//! drops, after `setuid` and before `exec`.
//!
//! It refuses (`EPERM`) the namespace calls (`unshare`, `setns`, `clone`
//! with a namespace flag), the mount family, the key calls, `bpf`,
//! `perf_event_open`, `userfaultfd`, io_uring and `ptrace`; `clone3` gets
//! `ENOSYS`, so libc falls back to `clone`, whose flags the filter can
//! read. A call of another architecture kills the process, and an x32
//! call is refused.

/// `AUDIT_ARCH_X86_64`.
pub const AUDIT_ARCH_X86_64: u32 = 0xc000_003e;
/// x32 calls carry this bit.
pub const X32_SYSCALL_BIT: u32 = 0x4000_0000;

/// x86_64 numbers (`arch/x86/entry/syscalls/syscall_64.tbl`).
pub const SYS_CLONE: u32 = 56;
pub const SYS_CLONE3: u32 = 435;

/// The refused calls, by name and x86_64 number.
pub const REFUSED: [(&str, u32); 23] = [
    ("ptrace", 101),
    ("pivot_root", 155),
    ("mount", 165),
    ("umount2", 166),
    ("add_key", 248),
    ("request_key", 249),
    ("keyctl", 250),
    ("unshare", 272),
    ("perf_event_open", 298),
    ("setns", 308),
    ("bpf", 321),
    ("userfaultfd", 323),
    ("io_uring_setup", 425),
    ("io_uring_enter", 426),
    ("io_uring_register", 427),
    ("open_tree", 428),
    ("move_mount", 429),
    ("fsopen", 430),
    ("fsconfig", 431),
    ("fsmount", 432),
    ("fspick", 433),
    ("mount_setattr", 442),
    ("open_tree_attr", 467),
];

/// `CLONE_NEWNS | CLONE_NEWCGROUP | CLONE_NEWUTS | CLONE_NEWIPC |
/// CLONE_NEWUSER | CLONE_NEWPID | CLONE_NEWNET`.
pub const CLONE_NAMESPACES: u32 =
    0x0002_0000 | 0x0200_0000 | 0x0400_0000 | 0x0800_0000 | 0x1000_0000 | 0x2000_0000 | 0x4000_0000;

pub const EPERM: u32 = 1;
pub const ENOSYS: u32 = 38;

pub const RET_KILL_PROCESS: u32 = 0x8000_0000;
pub const RET_ERRNO: u32 = 0x0005_0000;
pub const RET_ALLOW: u32 = 0x7fff_0000;

/// `struct sock_filter`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[repr(C)]
pub struct Insn {
    pub code: u16,
    pub jt: u8,
    pub jf: u8,
    pub k: u32,
}

const LD_W_ABS: u16 = 0x20;
const JEQ_K: u16 = 0x15;
const JGE_K: u16 = 0x35;
const JSET_K: u16 = 0x45;
const RET_K: u16 = 0x06;

/// `struct seccomp_data` offsets.
const NR: u32 = 0;
const ARCH: u32 = 4;
/// The low 32 bits of the first argument (little-endian).
const ARG0_LOW: u32 = 16;

#[derive(Clone, Copy)]
enum To {
    Next,
    Allow,
    Eperm,
    Enosys,
    Kill,
}

/// The filter.
pub fn program() -> Vec<Insn> {
    let mut body: Vec<(u16, To, To, u32)> = vec![
        (LD_W_ABS, To::Next, To::Next, ARCH),
        (JEQ_K, To::Next, To::Kill, AUDIT_ARCH_X86_64),
        (LD_W_ABS, To::Next, To::Next, NR),
        (JGE_K, To::Eperm, To::Next, X32_SYSCALL_BIT),
        (JEQ_K, To::Enosys, To::Next, SYS_CLONE3),
    ];
    body.extend(
        REFUSED
            .iter()
            .map(|&(_, nr)| (JEQ_K, To::Eperm, To::Next, nr)),
    );
    body.extend([
        (JEQ_K, To::Next, To::Allow, SYS_CLONE),
        (LD_W_ABS, To::Next, To::Next, ARG0_LOW),
        (JSET_K, To::Eperm, To::Allow, CLONE_NAMESPACES),
    ]);
    let tail = body.len();
    let at = |to: To, from: usize| -> u8 {
        let target = match to {
            To::Next => from + 1,
            To::Allow => tail,
            To::Eperm => tail + 1,
            To::Enosys => tail + 2,
            To::Kill => tail + 3,
        };
        u8::try_from(target - from - 1).expect("a jump within 255")
    };
    let mut program: Vec<Insn> = body
        .iter()
        .enumerate()
        .map(|(i, &(code, jt, jf, k))| Insn {
            code,
            jt: at(jt, i),
            jf: at(jf, i),
            k,
        })
        .collect();
    for k in [
        RET_ALLOW,
        RET_ERRNO | EPERM,
        RET_ERRNO | ENOSYS,
        RET_KILL_PROCESS,
    ] {
        program.push(Insn {
            code: RET_K,
            jt: 0,
            jf: 0,
            k,
        });
    }
    program
}

/// The rlimits each dropped child gets: (resource, soft and hard).
pub const CPU_SECONDS: u64 = 7200;
pub const FSIZE_BYTES: u64 = 2 << 30;
pub const NOFILE: u64 = 4096;
pub const CORE_BYTES: u64 = 0;

/// The dropped child's rule on `getgroups(0, NULL)`, the number of its
/// supplementary groups: none. std's drop calls `setgroups(0)` but lets an
/// `EPERM` pass (a user namespace whose `setgroups` is `deny`), and a group
/// it kept would reach recipe code. Any other count refuses, and so does a
/// failed call (-1): `Err` is the errno the child's start fails with.
pub fn no_groups_left(count: i32) -> Result<(), i32> {
    if count == 0 {
        Ok(())
    } else {
        Err(EPERM as i32)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_dropped_child_with_a_group_left_refuses() {
        assert_eq!(no_groups_left(0), Ok(()));
        for count in [1, 2, 65_536, -1, i32::MIN] {
            assert_eq!(no_groups_left(count), Err(libc::EPERM), "{count}");
        }
        // On this process's own groups, through the call the child makes.
        // SAFETY: a size of 0 asks for the count only; nothing is written.
        let count = unsafe { libc::getgroups(0, std::ptr::null_mut()) };
        let groups = rustix::process::getgroups().unwrap();
        assert_eq!(
            no_groups_left(count).is_ok(),
            groups.is_empty(),
            "{groups:?}"
        );
    }

    #[test]
    fn the_rlimits_are_frozen() {
        assert_eq!(
            (CPU_SECONDS, FSIZE_BYTES, NOFILE, CORE_BYTES),
            (7200, 2 * 1024 * 1024 * 1024, 4096, 0)
        );
    }

    /// Runs `program` on one call, as the kernel's classic BPF does.
    fn run(program: &[Insn], arch: u32, nr: u32, arg0: u64) -> u32 {
        let mut data = [0u8; 64];
        data[0..4].copy_from_slice(&nr.to_le_bytes());
        data[4..8].copy_from_slice(&arch.to_le_bytes());
        data[16..24].copy_from_slice(&arg0.to_le_bytes());
        let mut acc = 0u32;
        let mut pc = 0usize;
        loop {
            let insn = program[pc];
            pc += 1;
            match insn.code {
                LD_W_ABS => {
                    let at = insn.k as usize;
                    acc = u32::from_le_bytes(data[at..at + 4].try_into().unwrap());
                }
                RET_K => return insn.k,
                code => {
                    let taken = match code {
                        JEQ_K => acc == insn.k,
                        JGE_K => acc >= insn.k,
                        JSET_K => acc & insn.k != 0,
                        _ => panic!("unknown code {code:#x}"),
                    };
                    pc += usize::from(if taken { insn.jt } else { insn.jf });
                }
            }
        }
    }

    const X86: u32 = AUDIT_ARCH_X86_64;

    #[test]
    fn every_refused_call_gets_eperm_and_the_rest_runs() {
        let program = program();
        for (name, nr) in REFUSED {
            assert_eq!(run(&program, X86, nr, 0), RET_ERRNO | EPERM, "{name}");
        }
        for nr in [0, 1, 2, 3, 57, 59, 60, 231, 257, 334, 435 - 1] {
            assert_eq!(run(&program, X86, nr, 0), RET_ALLOW, "{nr}");
        }
        assert_eq!(run(&program, X86, SYS_CLONE3, 0), RET_ERRNO | ENOSYS);
    }

    #[test]
    fn clone_with_a_namespace_flag_is_refused() {
        let program = program();
        // A thread and a plain fork pass.
        assert_eq!(run(&program, X86, SYS_CLONE, 0x003d_0f00), RET_ALLOW);
        assert_eq!(run(&program, X86, SYS_CLONE, 0x0120_0011), RET_ALLOW);
        for flag in [
            0x0002_0000u64,
            0x0200_0000,
            0x0400_0000,
            0x0800_0000,
            0x1000_0000,
            0x2000_0000,
            0x4000_0000,
        ] {
            assert_eq!(
                run(&program, X86, SYS_CLONE, 0x11 | flag),
                RET_ERRNO | EPERM,
                "{flag:#x}"
            );
        }
    }

    #[test]
    fn another_architecture_is_killed_and_x32_refused() {
        let program = program();
        assert_eq!(run(&program, 0x4000_0003, 1, 0), RET_KILL_PROCESS);
        assert_eq!(
            run(&program, X86, X32_SYSCALL_BIT | 1, 0),
            RET_ERRNO | EPERM
        );
    }

    #[test]
    fn the_numbers_are_the_kernels() {
        let libc_numbers: [(&str, i64); 22] = [
            ("ptrace", libc::SYS_ptrace),
            ("pivot_root", libc::SYS_pivot_root),
            ("mount", libc::SYS_mount),
            ("umount2", libc::SYS_umount2),
            ("add_key", libc::SYS_add_key),
            ("request_key", libc::SYS_request_key),
            ("keyctl", libc::SYS_keyctl),
            ("unshare", libc::SYS_unshare),
            ("perf_event_open", libc::SYS_perf_event_open),
            ("setns", libc::SYS_setns),
            ("bpf", libc::SYS_bpf),
            ("userfaultfd", libc::SYS_userfaultfd),
            ("io_uring_setup", libc::SYS_io_uring_setup),
            ("io_uring_enter", libc::SYS_io_uring_enter),
            ("io_uring_register", libc::SYS_io_uring_register),
            ("open_tree", libc::SYS_open_tree),
            ("move_mount", libc::SYS_move_mount),
            ("fsopen", libc::SYS_fsopen),
            ("fsconfig", libc::SYS_fsconfig),
            ("fsmount", libc::SYS_fsmount),
            ("fspick", libc::SYS_fspick),
            ("mount_setattr", libc::SYS_mount_setattr),
        ];
        for (name, number) in libc_numbers {
            let ours = REFUSED.iter().find(|(n, _)| *n == name).unwrap().1;
            assert_eq!(i64::from(ours), number, "{name}");
        }
        assert_eq!(i64::from(SYS_CLONE), libc::SYS_clone);
        assert_eq!(i64::from(SYS_CLONE3), libc::SYS_clone3);
        assert_eq!(
            CLONE_NAMESPACES,
            (libc::CLONE_NEWNS
                | libc::CLONE_NEWCGROUP
                | libc::CLONE_NEWUTS
                | libc::CLONE_NEWIPC
                | libc::CLONE_NEWUSER
                | libc::CLONE_NEWPID
                | libc::CLONE_NEWNET) as u32
        );
        assert_eq!(EPERM as i32, libc::EPERM);
        assert_eq!(ENOSYS as i32, libc::ENOSYS);
    }
}
