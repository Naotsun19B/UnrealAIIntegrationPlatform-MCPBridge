//! Which process listens on a local TCP port, read from the IPv4 listener table.

use std::collections::BTreeSet;
use std::net::Ipv4Addr;

use windows_sys::Win32::Foundation::{ERROR_INSUFFICIENT_BUFFER, NO_ERROR};
use windows_sys::Win32::NetworkManagement::IpHelper::GetExtendedTcpTable;

use crate::platform::{PlatformError, PortOwnerBackend};

/// `AF_INET`.
const ADDRESS_FAMILY_IPV4: u32 = 2;

/// `TCP_TABLE_OWNER_PID_LISTENER`: listening sockets with their owning process.
const TCP_TABLE_OWNER_PID_LISTENER: i32 = 3;

/// How many times the table is read again while it keeps growing between the size query
/// and the read.
const MAX_TABLE_ALLOCATIONS: usize = 4;

/// Number of 32-bit words in the `dwNumEntries` header in front of the rows.
const TABLE_HEADER_WORDS: usize = 1;

/// Number of 32-bit words in one `MIB_TCPROW_OWNER_PID`: state, local address, local
/// port, remote address, remote port, owning process id.
const ROW_WORDS: usize = 6;

/// Position of the local address word inside a row.
const ROW_ADDRESS_WORD: usize = 1;

/// Position of the local port word inside a row.
const ROW_PORT_WORD: usize = 2;

/// Position of the owning process id word inside a row.
const ROW_PROCESS_ID_WORD: usize = 5;

/// Size of one table word in bytes.
const BYTES_PER_WORD: usize = 4;

/// The `bOrder` argument of `GetExtendedTcpTable`: the rows need no sorting.
const TABLE_NOT_SORTED: i32 = 0;

/// The reserved last argument of `GetExtendedTcpTable`, which must be zero.
const TABLE_RESERVED: u32 = 0;

/// One listening socket.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct ListenerRow {
    /// Local address the socket is bound to.
    address: Ipv4Addr,

    /// Local port.
    port: u16,

    /// Owning process id.
    process_id: u32,
}

/// Decode the 32-bit words of a `MIB_TCPTABLE_OWNER_PID` into rows.
///
/// `dwLocalAddr` holds the address in network byte order, so its little-endian bytes are
/// the octets in order. `dwLocalPort` holds the port in network byte order in its low 16
/// bits, which are the first two bytes of the little-endian word.
fn parse_owner_pid_table(words: &[u32]) -> Result<Vec<ListenerRow>, PlatformError> {
    let Some(&row_count) = words.first() else {
        return Err(PlatformError::Undecidable(
            "TCP table is shorter than its header",
        ));
    };
    let row_count = row_count as usize;
    let needed_words = row_count
        .checked_mul(ROW_WORDS)
        .and_then(|row_words| row_words.checked_add(TABLE_HEADER_WORDS))
        .ok_or(PlatformError::Undecidable("TCP table row count overflows"))?;
    if needed_words > words.len() {
        return Err(PlatformError::Undecidable(
            "TCP table claims more rows than it holds",
        ));
    }

    let mut rows = Vec::with_capacity(row_count);
    for index in 0..row_count {
        let start = TABLE_HEADER_WORDS + index * ROW_WORDS;
        let address_octets = words[start + ROW_ADDRESS_WORD].to_le_bytes();
        let port_bytes = words[start + ROW_PORT_WORD].to_le_bytes();
        rows.push(ListenerRow {
            address: Ipv4Addr::from(address_octets),
            port: u16::from_be_bytes([port_bytes[0], port_bytes[1]]),
            process_id: words[start + ROW_PROCESS_ID_WORD],
        });
    }
    Ok(rows)
}

/// Process ids that take connections to `host:port`.
///
/// Rows bound to the host itself win; only when there is none do rows bound to the
/// wildcard address count, because a specific bind takes the connections for its address
/// ahead of a wildcard bind on the same port. Other specific addresses never count.
fn select_listener_process_ids(rows: &[ListenerRow], host: Ipv4Addr, port: u16) -> Vec<u32> {
    let collect = |address: Ipv4Addr| -> BTreeSet<u32> {
        rows.iter()
            .filter(|row| row.port == port && row.address == address)
            .map(|row| row.process_id)
            .collect()
    };

    let exact = collect(host);
    if !exact.is_empty() {
        return exact.into_iter().collect();
    }
    collect(Ipv4Addr::UNSPECIFIED).into_iter().collect()
}

/// Read the IPv4 listener table from the system.
fn read_listener_rows() -> Result<Vec<ListenerRow>, PlatformError> {
    let mut size_in_bytes: u32 = 0;
    // SAFETY: a null table with a size pointer only asks for the required size.
    let mut result = unsafe {
        GetExtendedTcpTable(
            std::ptr::null_mut(),
            &mut size_in_bytes,
            TABLE_NOT_SORTED,
            ADDRESS_FAMILY_IPV4,
            TCP_TABLE_OWNER_PID_LISTENER,
            TABLE_RESERVED,
        )
    };

    let mut buffer: Vec<u32> = Vec::new();
    let mut allocations = 0;
    while result == ERROR_INSUFFICIENT_BUFFER {
        if allocations >= MAX_TABLE_ALLOCATIONS {
            return Err(PlatformError::Os(result));
        }
        allocations += 1;
        // A u32 buffer keeps the table aligned the way the system writes it.
        buffer = vec![0u32; (size_in_bytes as usize).div_ceil(BYTES_PER_WORD)];
        // SAFETY: the buffer holds at least `size_in_bytes` bytes and outlives the call.
        result = unsafe {
            GetExtendedTcpTable(
                buffer.as_mut_ptr().cast(),
                &mut size_in_bytes,
                TABLE_NOT_SORTED,
                ADDRESS_FAMILY_IPV4,
                TCP_TABLE_OWNER_PID_LISTENER,
                TABLE_RESERVED,
            )
        };
    }

    if result != NO_ERROR {
        return Err(PlatformError::Os(result));
    }
    if buffer.is_empty() {
        return Ok(Vec::new());
    }
    let valid_words = (size_in_bytes as usize / BYTES_PER_WORD).min(buffer.len());
    parse_owner_pid_table(&buffer[..valid_words])
}

/// Port ownership lookup through the system's listener table. Needs no administrator
/// rights.
#[derive(Debug, Default, Clone, Copy)]
pub(crate) struct WindowsPortOwner;

impl PortOwnerBackend for WindowsPortOwner {
    fn listening_process_ids(&self, host: Ipv4Addr, port: u16) -> Result<Vec<u32>, PlatformError> {
        let rows = read_listener_rows()?;
        Ok(select_listener_process_ids(&rows, host, port))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Table state value of a listening socket (`MIB_TCP_STATE_LISTEN`).
    const LISTEN_STATE: u32 = 2;

    /// Build the words of one row with the address and port in network byte order.
    fn row(address: [u8; 4], port: u16, process_id: u32) -> [u32; ROW_WORDS] {
        let port_bytes = port.to_be_bytes();
        [
            LISTEN_STATE,
            u32::from_le_bytes(address),
            u32::from_le_bytes([port_bytes[0], port_bytes[1], 0, 0]),
            0,
            0,
            process_id,
        ]
    }

    /// Build a whole table: the row count header followed by the given rows.
    fn table(rows: &[[u32; ROW_WORDS]]) -> Vec<u32> {
        let mut words = vec![rows.len() as u32];
        for row_words in rows {
            words.extend_from_slice(row_words);
        }
        words
    }

    #[test]
    fn decodes_address_port_and_process_id_of_a_row() {
        let words = table(&[row([127, 0, 0, 1], 8765, 42)]);
        let rows = parse_owner_pid_table(&words).expect("the table is well formed");
        assert_eq!(
            rows,
            vec![ListenerRow {
                address: Ipv4Addr::new(127, 0, 0, 1),
                port: 8765,
                process_id: 42
            }]
        );
    }

    #[test]
    fn rejects_a_table_with_fewer_rows_than_its_count_claims() {
        let mut words = table(&[row([127, 0, 0, 1], 80, 1)]);
        words[0] = 2;
        assert!(parse_owner_pid_table(&words).is_err());
        assert!(parse_owner_pid_table(&[]).is_err());
    }

    #[test]
    fn an_exact_bind_wins_over_the_wildcard_and_other_addresses() {
        let words = table(&[
            row([0, 0, 0, 0], 9000, 10),
            row([127, 0, 0, 1], 9000, 20),
            row([192, 168, 0, 5], 9000, 30),
        ]);
        let rows = parse_owner_pid_table(&words).expect("the table is well formed");
        let host = Ipv4Addr::new(127, 0, 0, 1);
        assert_eq!(select_listener_process_ids(&rows, host, 9000), vec![20]);
    }

    #[test]
    fn the_wildcard_counts_only_without_an_exact_bind() {
        let words = table(&[row([0, 0, 0, 0], 9000, 10), row([10, 0, 0, 1], 9000, 30)]);
        let rows = parse_owner_pid_table(&words).expect("the table is well formed");
        let host = Ipv4Addr::new(127, 0, 0, 1);
        assert_eq!(select_listener_process_ids(&rows, host, 9000), vec![10]);
        assert!(select_listener_process_ids(&rows, host, 9001).is_empty());
    }
}
