#[cfg(windows)]
use std::io::BufRead;
use std::io::{self, Write};

use zstd::stream::raw::{Decoder, Operation};

use crate::invalid;

const FRAME_MAGIC: [u8; 4] = [0x28, 0xb5, 0x2f, 0xfd];

/// Read and verify just the first frame, including its checksum.
#[cfg(windows)]
pub(crate) fn read_header_frame(mut source: impl BufRead) -> io::Result<Option<Vec<u8>>> {
    let first = source.fill_buf()?;
    if first.len() < FRAME_MAGIC.len() {
        return Ok(None);
    }
    check_frame_header(first, 0)?;

    let mut decoder = Decoder::new()?;
    let mut output = vec![0; zstd::zstd_safe::DCtx::out_size()];
    let mut header = Vec::new();
    loop {
        let input = source.fill_buf()?;
        let step = decoder
            .run_on_buffers(input, &mut output)
            .map_err(|error| invalid(format!("invalid Zstandard header frame: {error}")))?;
        source.consume(step.bytes_read);
        header.extend_from_slice(&output[..step.bytes_written]);
        if step.remaining == 0 {
            check_header_record(&header)?;
            return Ok(Some(header));
        }
        if step.bytes_read == 0 && step.bytes_written == 0 {
            return Ok(None);
        }
    }
}

fn check_frame_header(bytes: &[u8], offset: usize) -> io::Result<()> {
    if !bytes.starts_with(&FRAME_MAGIC) {
        return Err(invalid(format!(
            "invalid Zstandard frame magic at byte {offset}"
        )));
    }
    if bytes
        .get(FRAME_MAGIC.len())
        .is_some_and(|descriptor| descriptor & 0x18 != 0)
    {
        return Err(invalid(format!(
            "reserved Zstandard frame-header bit at byte {offset}"
        )));
    }
    Ok(())
}

fn check_header_record(plaintext: &[u8]) -> io::Result<()> {
    let header = plaintext.strip_suffix(b"\n");
    if !header.is_some_and(|record| !record.is_empty() && !record.contains(&b'\n')) {
        return Err(invalid(
            "first Zstandard frame must contain exactly one header record",
        ));
    }
    Ok(())
}

pub(crate) struct DecodedFrames {
    pub plaintext: Vec<u8>,
    pub torn: Option<TornFrame>,
}

pub(crate) struct TornFrame {
    #[cfg(windows)]
    pub offset: usize,
    #[cfg(windows)]
    pub plaintext_offset: usize,
}

/// Decode each frame independently so a failed checksum cannot turn into a
/// recoverable EOF. Rows delivered by an incomplete final frame are retained.
pub(crate) fn decode(source: &[u8]) -> io::Result<(Vec<u8>, bool)> {
    let decoded = decode_with_layout(source)?;
    Ok((decoded.plaintext, decoded.torn.is_some()))
}

pub(crate) fn decode_with_layout(source: &[u8]) -> io::Result<DecodedFrames> {
    let mut plaintext = Vec::new();
    let mut output = vec![0; zstd::zstd_safe::DCtx::out_size()];
    let mut decoder = Decoder::new()?;
    let mut position = 0;
    let mut has_header = false;

    while position < source.len() {
        let start = position;
        #[cfg(windows)]
        let plaintext_offset = plaintext.len();
        let torn_frame = || TornFrame {
            #[cfg(windows)]
            offset: start,
            #[cfg(windows)]
            plaintext_offset,
        };
        if source.len() - start < FRAME_MAGIC.len() && has_header {
            return Ok(DecodedFrames {
                plaintext,
                torn: Some(torn_frame()),
            });
        }
        check_frame_header(&source[start..], start)?;
        decoder.reinit()?;
        loop {
            let step = decoder
                .run_on_buffers(&source[position..], &mut output)
                .map_err(|error| {
                    invalid(format!("invalid Zstandard frame at byte {start}: {error}"))
                })?;
            position += step.bytes_read;
            plaintext.extend_from_slice(&output[..step.bytes_written]);
            if step.remaining == 0 {
                break;
            }
            if step.bytes_read == 0 && step.bytes_written == 0 {
                if position == source.len() && has_header {
                    return Ok(DecodedFrames {
                        plaintext,
                        torn: Some(torn_frame()),
                    });
                }
                return Err(invalid(format!(
                    "incomplete Zstandard frame at byte {start}"
                )));
            }
        }

        if !has_header {
            check_header_record(&plaintext)?;
            has_header = true;
        }
    }

    Ok(DecodedFrames {
        plaintext,
        torn: None,
    })
}

pub(crate) fn write(
    output: &mut impl Write,
    contents: impl FnOnce(&mut dyn Write) -> io::Result<()>,
) -> io::Result<()> {
    finish_frame(zstd::stream::write::Encoder::new(output, 0)?, contents)
}

#[cfg(windows)]
pub(crate) fn write_with_context(
    output: &mut impl Write,
    context: &mut zstd::zstd_safe::CCtx<'static>,
    contents: impl FnOnce(&mut dyn Write) -> io::Result<()>,
) -> io::Result<()> {
    // with_context starts a new independent frame, even after an interrupted encoding.
    finish_frame(
        zstd::stream::write::Encoder::with_context(output, context),
        contents,
    )
}

fn finish_frame(
    mut frame: zstd::stream::write::Encoder<'_, impl Write>,
    contents: impl FnOnce(&mut dyn Write) -> io::Result<()>,
) -> io::Result<()> {
    frame.include_checksum(true)?;
    contents(&mut frame)?;
    frame.finish()?;
    Ok(())
}

#[cfg(all(test, windows))]
mod tests {
    use super::*;

    #[test]
    fn reused_encoder_emits_independent_frames_after_failed_encoding() -> io::Result<()> {
        let mut context = zstd::zstd_safe::CCtx::create();
        for len in [400_000, 80, 190_000, 128] {
            let data: Vec<_> = (0..len).map(|n| (n % 251) as u8).collect();
            let mut old = Vec::new();
            write(&mut old, |frame| frame.write_all(&data))?;

            let mut discarded = Vec::new();
            let error = write_with_context(&mut discarded, &mut context, |frame| {
                frame.write_all(&data)?;
                Err(io::Error::other("fixture encoding failed"))
            })
            .unwrap_err();
            assert_eq!(error.to_string(), "fixture encoding failed");

            let mut reused = Vec::new();
            write_with_context(&mut reused, &mut context, |frame| frame.write_all(&data))?;
            assert_eq!(reused, old);
            assert_eq!(zstd::stream::decode_all(reused.as_slice())?, data);
        }
        Ok(())
    }
}
