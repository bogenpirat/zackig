use socket2::{SockAddr, Socket};
use std::io;
use std::net::{SocketAddr, UdpSocket};
use std::os::windows::io::AsRawSocket;
use windows::Win32::Foundation::HANDLE;
use windows::Win32::NetworkManagement::QoS::{
    QOS_NON_ADAPTIVE_FLOW, QOS_VERSION, QOSAddSocketToFlow, QOSCloseHandle, QOSCreateHandle,
    QOSTrafficTypeVoice,
};
use windows::Win32::Networking::WinSock::{SIO_UDP_CONNRESET, SOCKET, WSAIoctl};
use windows::Win32::System::Threading::{
    GetCurrentThread, SetThreadPriority, THREAD_PRIORITY_TIME_CRITICAL,
};

/// Without this, sending to a client that just left makes the next receive fail.
pub fn prepare_voice_socket(socket: &Socket) -> io::Result<()> {
    let enabled = 0_u32;
    let mut returned = 0;
    let result = unsafe {
        WSAIoctl(
            SOCKET(socket.as_raw_socket() as usize),
            SIO_UDP_CONNRESET,
            Some((&raw const enabled).cast()),
            size_of_val(&enabled) as u32,
            None,
            0,
            &mut returned,
            None,
            None,
        )
    };
    if result == 0 {
        Ok(())
    } else {
        Err(io::Error::last_os_error())
    }
}

/// Lets the calling thread run ahead of ordinary programs, such as a running game.
pub fn raise_thread_priority() {
    // Voice still works at normal priority, so a refusal is not an error.
    let _ = unsafe { SetThreadPriority(GetCurrentThread(), THREAD_PRIORITY_TIME_CRITICAL) };
}

/// Marks traffic as voice so that switches and Wi-Fi send it first. Windows ignores the
/// portable socket option for this and wants every destination registered instead.
pub struct VoicePriority {
    handle: Option<HANDLE>,
    socket: SOCKET,
}

// SAFETY: qWAVE handles may be used from any thread.
unsafe impl Send for VoicePriority {}
unsafe impl Sync for VoicePriority {}

impl VoicePriority {
    /// Does nothing if the Windows QoS service is unavailable; voice works without it.
    /// `socket` must stay open for as long as the result is used.
    pub fn new(socket: &UdpSocket) -> Self {
        let version = QOS_VERSION {
            MajorVersion: 1,
            MinorVersion: 0,
        };
        let mut handle = HANDLE::default();
        let created = unsafe { QOSCreateHandle(&version, &mut handle) };
        Self {
            handle: created.as_bool().then_some(handle),
            socket: SOCKET(socket.as_raw_socket() as usize),
        }
    }

    /// May take several milliseconds, so never call this from a voice thread.
    pub fn add_destination(&self, address: SocketAddr) {
        let Some(handle) = self.handle else { return };
        let address = SockAddr::from(address);
        let mut flow = 0;
        // Errors only cost the marking.
        let _ = unsafe {
            QOSAddSocketToFlow(
                handle,
                self.socket,
                Some(address.as_ptr().cast()),
                QOSTrafficTypeVoice,
                Some(QOS_NON_ADAPTIVE_FLOW),
                &mut flow,
            )
        };
    }
}

impl Drop for VoicePriority {
    fn drop(&mut self) {
        if let Some(handle) = self.handle {
            let _ = unsafe { QOSCloseHandle(handle) };
        }
    }
}
