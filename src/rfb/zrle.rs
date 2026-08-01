use anyhow::{Context, Result, bail, ensure};
use flate2::{Decompress, FlushDecompress, Status};

pub struct ZrleStream {
    decompressor: Decompress,
}

impl ZrleStream {
    pub fn new() -> Self {
        Self {
            decompressor: Decompress::new(true),
        }
    }

    pub fn decode(&mut self, compressed: &[u8], maximum_output: usize) -> Result<Vec<u8>> {
        ensure!(
            maximum_output <= 512 * 1024 * 1024,
            "unsafe ZRLE output limit"
        );
        let mut output = Vec::with_capacity(compressed.len().saturating_mul(4).min(maximum_output));
        let mut consumed = 0_usize;
        loop {
            let before_in = self.decompressor.total_in();
            let before_out = self.decompressor.total_out();
            let mut buffer = [0_u8; 65_536];
            let status = self
                .decompressor
                .decompress(&compressed[consumed..], &mut buffer, FlushDecompress::Sync)
                .context("invalid ZRLE zlib stream")?;
            let used_in = (self.decompressor.total_in() - before_in) as usize;
            let produced = (self.decompressor.total_out() - before_out) as usize;
            consumed += used_in;
            ensure!(
                output.len().saturating_add(produced) <= maximum_output,
                "ZRLE output exceeds rectangle limit"
            );
            output.extend_from_slice(&buffer[..produced]);

            if status == Status::StreamEnd {
                bail!("unexpected end of persistent ZRLE stream");
            }
            if consumed == compressed.len() && produced < buffer.len() {
                break;
            }
            if used_in == 0 && produced == 0 {
                if status == Status::BufError && consumed == compressed.len() {
                    break;
                }
                bail!("ZRLE decompressor made no progress");
            }
        }
        Ok(output)
    }
}

pub struct Cursor<'a> {
    data: &'a [u8],
    offset: usize,
}

impl<'a> Cursor<'a> {
    pub fn new(data: &'a [u8]) -> Self {
        Self { data, offset: 0 }
    }
    pub fn remaining(&self) -> usize {
        self.data.len() - self.offset
    }
    pub fn byte(&mut self) -> Result<u8> {
        Ok(self.take(1)?[0])
    }
    pub fn take(&mut self, count: usize) -> Result<&'a [u8]> {
        let end = self
            .offset
            .checked_add(count)
            .context("ZRLE length overflow")?;
        ensure!(end <= self.data.len(), "truncated ZRLE tile data");
        let result = &self.data[self.offset..end];
        self.offset = end;
        Ok(result)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use flate2::{Compress, Compression, FlushCompress};

    fn compress_block(compressor: &mut Compress, input: &[u8]) -> Vec<u8> {
        let before_in = compressor.total_in();
        let before_out = compressor.total_out();
        let mut output = [0_u8; 1024];
        compressor
            .compress(input, &mut output, FlushCompress::Sync)
            .unwrap();
        assert_eq!((compressor.total_in() - before_in) as usize, input.len());
        output[..(compressor.total_out() - before_out) as usize].to_vec()
    }

    #[test]
    fn persistent_stream_decodes_successive_sync_flushed_blocks() {
        let mut compressor = Compress::new(Compression::fast(), true);
        let first = compress_block(&mut compressor, b"first rectangle");
        let second = compress_block(&mut compressor, b"second rectangle reuses dictionary");
        let mut decoder = ZrleStream::new();
        assert_eq!(decoder.decode(&first, 1024).unwrap(), b"first rectangle");
        assert_eq!(
            decoder.decode(&second, 1024).unwrap(),
            b"second rectangle reuses dictionary"
        );
    }

    #[test]
    fn output_limit_is_enforced() {
        let mut compressor = Compress::new(Compression::fast(), true);
        let block = compress_block(&mut compressor, &[42; 256]);
        let mut decoder = ZrleStream::new();
        assert!(decoder.decode(&block, 32).is_err());
    }
}
