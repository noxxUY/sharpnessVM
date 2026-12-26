use std::{fs::File, io, ops::Range};

#[cfg(not(windows))]
pub(super) fn allocated_ranges(_file: &File, len: u64) -> io::Result<Vec<Range<u64>>> {
    Ok((len != 0).then_some(0..len).into_iter().collect())
}

#[cfg(windows)]
pub(super) fn allocated_ranges(file: &File, len: u64) -> io::Result<Vec<Range<u64>>> {
    use std::os::windows::fs::MetadataExt;
    use std::os::windows::io::AsRawHandle;
    use windows::Win32::{
        Foundation::{ERROR_INVALID_FUNCTION, ERROR_INVALID_PARAMETER, ERROR_MORE_DATA, ERROR_NOT_SUPPORTED, HANDLE},
        System::{
            IO::DeviceIoControl,
            Ioctl::{FILE_ALLOCATED_RANGE_BUFFER, FSCTL_QUERY_ALLOCATED_RANGES},
        },
    };

    if len == 0 || len > i64::MAX as u64 {
        return Ok((len != 0).then_some(0..len).into_iter().collect());
    }
    if file.metadata().map_or(true, |metadata| metadata.file_attributes() & 0x800 != 0) {
        return Ok(vec![0..len]);
    }
    let handle = HANDLE(file.as_raw_handle());
    let mut ranges: Vec<Range<u64>> = Vec::new();
    let mut cursor = 0u64;
    while cursor < len {
        let input = FILE_ALLOCATED_RANGE_BUFFER { FileOffset: cursor as i64, Length: (len - cursor) as i64 };
        let mut output = [FILE_ALLOCATED_RANGE_BUFFER::default(); 128];
        let mut returned = 0u32;
        let result = unsafe {
            DeviceIoControl(
                handle,
                FSCTL_QUERY_ALLOCATED_RANGES,
                Some((&raw const input).cast()),
                size_of_val(&input) as u32,
                Some(output.as_mut_ptr().cast()),
                size_of_val(&output) as u32,
                Some(&mut returned),
                None,
            )
        };
        let more = match result {
            Ok(()) => false,
            Err(e) if e.code() == ERROR_MORE_DATA.to_hresult() => true,
            Err(e)
                if e.code() == ERROR_INVALID_FUNCTION.to_hresult()
                    || e.code() == ERROR_INVALID_PARAMETER.to_hresult()
                    || e.code() == ERROR_NOT_SUPPORTED.to_hresult() =>
            {
                return Ok((len != 0).then_some(0..len).into_iter().collect());
            }
            Err(e) => return Err(io::Error::other(e)),
        };
        let count = returned as usize / size_of::<FILE_ALLOCATED_RANGE_BUFFER>();
        if count == 0 {
            if more {
                return Err(io::Error::other("allocated range query made no progress"));
            }
            break;
        }
        let mut next = cursor;
        for range in &output[..count.min(output.len())] {
            let start = (range.FileOffset.max(0) as u64).min(len);
            let end = start.saturating_add(range.Length.max(0) as u64).min(len);
            if start < end {
                if let Some(last) = ranges.last_mut() {
                    if start <= last.end {
                        last.end = last.end.max(end);
                    } else {
                        ranges.push(start..end);
                    }
                } else {
                    ranges.push(start..end);
                }
                next = next.max(end);
            }
        }
        if !more {
            break;
        }
        if next <= cursor {
            return Err(io::Error::other("allocated range query made no progress"));
        }
        cursor = next;
    }
    Ok(ranges)
}
