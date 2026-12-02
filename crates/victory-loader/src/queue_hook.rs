//! Connects the verified title task queue to the Yonixz mod menu.
// Adapted from ReVIctory by ReTerryDavis and contributors (GPL-3.0).
// https://github.com/ReTerryDavis/ReVIctory

/// The function's offset in the image.
pub const QUEUE_AT: usize = 0x2e_5b80;
/// `push r14 ; push rsi ; push rdi ; push rbx`: the bytes replaced.
pub const PROLOGUE: [u8; 5] = [0x41, 0x56, 0x56, 0x57, 0x53];
/// Its first bytes as compared: the prologue, `sub rsp, 48h ; mov rdi, rdx
/// ; mov eax, [rip+...]`.
pub const HEAD: [u8; 14] = [0x41, 0x56, 0x56, 0x57, 0x53, 0x48, 0x83, 0xec, 0x48, 0x48, 0x89, 0xd7, 0x8b, 0x05];

/// `rel32` from the end of an instruction at `end` to `to`.
fn rel(end: usize, to: usize) -> Option<[u8; 4]> {
    Some(i32::try_from(to as i64 - end as i64).ok()?.to_le_bytes())
}

/// The stub at `stub`: `push rcx ; push rdx ; sub rsp, 28h ; mov rax,
/// callback ; call rax ; add rsp, 28h ; pop rdx ; pop rcx`, the prologue,
/// `jmp` back behind it. (At the entry the stack is 8 off 16; two pushes
/// and 28h make the call's aligned. The function takes `ecx` and `rdx`;
/// `r8`/`r9` are not its arguments.)
fn stub(stub: usize, function: usize, callback: usize) -> Option<Vec<u8>> {
    let mut code = vec![0x51, 0x52, 0x48, 0x83, 0xec, 0x28, 0x48, 0xb8];
    code.extend((callback as u64).to_le_bytes());
    code.extend([0xff, 0xd0, 0x48, 0x83, 0xc4, 0x28, 0x5a, 0x59]);
    code.extend(PROLOGUE);
    code.push(0xe9);
    let end = stub + code.len() + 4;
    code.extend(rel(end, function + PROLOGUE.len())?);
    Some(code)
}

/// Installs the queue callback before any title thread runs.
///
/// # Safety
/// `base` is the mapped image, which stays live for the callback and has not started.
pub unsafe fn install(
    base: usize,
    size: usize,
    callback: extern "system" fn(i32, usize),
) -> Result<(), &'static str> {
    use windows_sys::Win32::System::Diagnostics::Debug::FlushInstructionCache;
    use windows_sys::Win32::System::Memory::{PAGE_EXECUTE_READWRITE, VirtualProtect};
    use windows_sys::Win32::System::Threading::GetCurrentProcess;

    if QUEUE_AT + HEAD.len() > size {
        return Err("task queue is outside the title image");
    }
    let function = base + QUEUE_AT;
    // SAFETY: the checked address is inside the mapped image.
    if unsafe { std::slice::from_raw_parts(function as *const u8, HEAD.len()) } != HEAD.as_slice() {
        return Err("unrecognized task queue prologue");
    }
    let stub_at = crate::console_insn::near(function).ok_or("no memory near the title task queue")?;
    let code = stub(stub_at, function, callback as usize).ok_or("task queue callback out of reach")?;
    let jump = rel(function + 5, stub_at).ok_or("task queue jump out of reach")?;
    let mut patch = [0xe9; 5];
    patch[1..].copy_from_slice(&jump);
    let at = function as *mut u8;
    let mut old = 0;
    // SAFETY: fresh stub memory and the preflight-checked title entry.
    unsafe {
        if VirtualProtect(at.cast(), patch.len(), PAGE_EXECUTE_READWRITE, &mut old) == 0 {
            return Err("task queue prologue is not writable");
        }
        std::ptr::copy_nonoverlapping(code.as_ptr(), stub_at as *mut u8, code.len());
        std::ptr::copy_nonoverlapping(patch.as_ptr(), at, patch.len());
        let mut ignored = 0;
        VirtualProtect(at.cast(), patch.len(), old, &mut ignored);
        FlushInstructionCache(GetCurrentProcess(), stub_at as *const _, code.len());
        FlushInstructionCache(GetCurrentProcess(), at.cast(), patch.len());
    }
    Ok(())
}
