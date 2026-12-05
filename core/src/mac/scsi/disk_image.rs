//! SCSI disk image abstraction

use anyhow::{Context, Result, bail};
#[cfg(feature = "mmap")]
use memmap2::MmapMut;
use std::path::{Path, PathBuf};

pub trait DiskImage: Send {
    fn byte_len(&self) -> usize;
    fn read_bytes(&self, offset: usize, length: usize) -> Vec<u8>;
    fn write_bytes(&mut self, offset: usize, data: &[u8]);
    fn media_bytes(&self) -> Option<&[u8]>;
    fn image_path(&self) -> Option<&Path>;
    fn branch_media(&mut self, _path: &Path) -> Result<()> {
        bail!("branch_media not supported");
    }
}

pub(crate) struct FileDiskImage {
    /// Disk contents
    #[cfg(feature = "mmap")]
    disk: MmapMut,

    #[cfg(not(feature = "mmap"))]
    disk: Vec<u8>,

    /// Path where the original image resides
    path: PathBuf,
}

impl FileDiskImage {
    pub(crate) fn open(filename: &Path, writable: bool) -> Result<Self> {
        Self::open_file(filename, writable)
    }

    pub(super) fn open_block_sized(
        filename: &Path,
        writable: bool,
        block_size: usize,
    ) -> Result<Self> {
        let image = Self::open_file(filename, writable)?;
        if !image.byte_len().is_multiple_of(block_size) {
            bail!(
                "Cannot load disk image {}: not multiple of {}",
                filename.display(),
                block_size
            );
        }
        Ok(image)
    }

    fn open_file(filename: &Path, writable: bool) -> Result<Self> {
        if !filename.exists() {
            bail!("File not found: {}", filename.display());
        }

        #[cfg(feature = "mmap")]
        let disk = Self::mmap_file(filename, writable)?;

        #[cfg(not(feature = "mmap"))]
        let disk = {
            let _ = writable;

            use std::fs;

            fs::read(filename)
                .with_context(|| format!("Failed to open file {}", filename.display()))?
        };

        Ok(Self {
            disk,
            path: filename.to_path_buf(),
        })
    }

    #[cfg(feature = "mmap")]
    fn mmap_file(filename: &Path, writable: bool) -> Result<MmapMut> {
        use fs2::FileExt;
        use std::fs::OpenOptions;
        use std::io::{Seek, SeekFrom};

        if !filename.exists() {
            bail!("File not found: {}", filename.display());
        }
        let mut f = OpenOptions::new()
            .read(true)
            .write(writable)
            .open(filename)
            .with_context(|| format!("Failed to open {}", filename.display()))?;
        let file_size = f.seek(SeekFrom::End(0))? as usize;
        f.seek(SeekFrom::Start(0))?;
        f.try_lock_exclusive()
            .with_context(|| format!("Failed to lock {}", filename.display()))?;
        let mmapped = unsafe {
            use memmap2::MmapOptions;

            let mut mmap = MmapOptions::new();
            let mmap = mmap.len(file_size);

            if writable {
                mmap.map_mut(&f)
            } else {
                // Using map_copy lets us keep the file read-only while still returning an MmapMut.
                mmap.map_copy(&f)
            }
            .with_context(|| format!("Failed to mmap file {}", filename.display()))?
        };
        Ok(mmapped)
    }
}

impl DiskImage for FileDiskImage {
    fn byte_len(&self) -> usize {
        self.disk.len()
    }

    fn read_bytes(&self, offset: usize, length: usize) -> Vec<u8> {
        self.disk[offset..(offset + length)].to_vec()
    }

    fn write_bytes(&mut self, offset: usize, data: &[u8]) {
        self.disk[offset..(offset + data.len())].copy_from_slice(data);
    }

    fn media_bytes(&self) -> Option<&[u8]> {
        Some(&self.disk)
    }

    fn image_path(&self) -> Option<&Path> {
        Some(self.path.as_ref())
    }

    fn branch_media(&mut self, path: &Path) -> Result<()> {
        #[cfg(feature = "mmap")]
        {
            use std::fs::File;
            use std::io::Write;

            // Create a fresh disk file
            {
                let mut f = File::create(path)?;
                f.write_all(&self.disk)?;
            }
            self.disk = Self::mmap_file(path, true)?;
            self.path = path.to_path_buf();
            Ok(())
        }
        #[cfg(not(feature = "mmap"))]
        {
            let _ = path;
            bail!("Requires 'mmap' feature");
        }
    }
}

/// A virtual SCSI disk that turns a Mini vMac-style HFS *volume* image into a
/// bootable *device* image.
///
/// Volume images contain just a single HFS volume with no Apple partition map
/// or SCSI driver, so real Macs cannot boot from them. This adapter synthesizes
/// the partition structures that `djjr convert to-device` produces: a Driver
/// Descriptor Map in block 0, three Apple partition map entries, the standard
/// Apple_Driver43 SCSI driver in blocks 64..95, and the volume's bytes starting
/// at block 96 (offset 0xC000).
///
/// The partition map's status flags are critical: the HFS entry must carry the
/// bootable bit (0x02) or the ROM will not boot from the disk.
pub(crate) struct VolumeDiskImage {
    /// The assembled device image: prefix + driver + original volume
    data: Vec<u8>,
    path: PathBuf,
}

const PARTITION_BLOCK: usize = 512;
const VOLUME_START_BLOCK: usize = 96;
const VOLUME_START: usize = VOLUME_START_BLOCK * PARTITION_BLOCK; // 0xC000
/// Bytes the Mac sees as the device: prefix, volume, plus djjr's 3-block trailer.
const TRAILER_BLOCKS: usize = 3;
const DRIVER: &[u8] = include_bytes!("data/apple_driver43.bin");
/// Blocks 0..=2 of djjr's output: the Driver Descriptor Map and the first two
/// partition map entries. Those are constant for every volume (the driver
/// entry has driver-specific reserved fields the ROM may check), while the HFS
/// entry in block 3 is synthesized per volume.
const PARTITION_PREFIX: &[u8] = include_bytes!("data/partition_prefix.bin");

impl VolumeDiskImage {
    /// Open `filename` as an HFS volume image and synthesize a device image.
    pub(crate) fn open(filename: &Path) -> Result<Self> {
        let volume = std::fs::read(filename)
            .with_context(|| format!("Failed to read volume image {}", filename.display()))?;
        if volume.len() % PARTITION_BLOCK != 0 {
            bail!(
                "Volume image {} is not a multiple of {} bytes",
                filename.display(),
                PARTITION_BLOCK
            );
        }

        let volume_blocks = (volume.len() / PARTITION_BLOCK) as u32;
        let total = VOLUME_START + volume.len() + TRAILER_BLOCKS * PARTITION_BLOCK;
        let mut data = vec![0u8; total];

        // Blocks 0..=2: Driver Descriptor Map and the partition map and driver
        // entries. Start from djjr's template so every field the ROM uses is
        // correct, then patch the total device block count in the DDM: djjr
        // writes volume_blocks + 99.
        data[..PARTITION_PREFIX.len()].copy_from_slice(PARTITION_PREFIX);
        let device_blocks = volume_blocks + VOLUME_START_BLOCK as u32 + TRAILER_BLOCKS as u32;
        data[0x04..0x08].copy_from_slice(&device_blocks.to_be_bytes());

        // Read the volume name from the HFS Master Directory Block so the
        // partition entry matches the volume (cosmetic, but matches djjr).
        let volume_name = hfs_volume_name(&volume);

        // Entry 3 (block 3): the HFS volume (blocks 96..end). Status 0xb7
        // includes the bootable bit (0x02) and the "has boot code" bit (0x20).
        write_partition_entry(
            &mut data,
            3,
            volume_blocks,
            VOLUME_START_BLOCK as u32,
            volume_blocks,
            0xb7,
            0,
            0,
            &volume_name,
            b"Apple_HFS",
        );

        // Copy the driver into blocks 64..=95.
        data[0x40 * PARTITION_BLOCK..0x40 * PARTITION_BLOCK + DRIVER.len()].copy_from_slice(DRIVER);

        // Copy the HFS volume at block 96.
        data[VOLUME_START..VOLUME_START + volume.len()].copy_from_slice(&volume);

        Ok(Self {
            data,
            path: filename.to_path_buf(),
        })
    }
}

/// Reads the 27-byte Pascal-string volume name from the HFS MDB at offset 0x400.
fn hfs_volume_name(volume: &[u8]) -> Vec<u8> {
    const MDB: usize = 0x400;
    if volume.len() < MDB + 0x25 {
        return b"System".to_vec();
    }
    let len = volume[MDB + 0x24] as usize;
    let len = len.min(27).min(volume.len() - MDB - 0x25);
    volume[MDB + 0x25..MDB + 0x25 + len].to_vec()
}

/// Writes one Apple partition map entry into block `entry` (1-based).
#[allow(clippy::too_many_arguments)]
fn write_partition_entry(
    data: &mut [u8],
    entry: usize,
    count: u32,
    start: u32,
    logical_length: u32,
    status: u32,
    boot_start: u32,
    boot_length: u32,
    name: &[u8],
    ptype: &[u8],
) {
    let base = entry * PARTITION_BLOCK;
    data[base..base + 2].copy_from_slice(b"PM");
    // Number of partition map entries (always 3)
    data[base + 4..base + 8].copy_from_slice(&3u32.to_be_bytes());
    // Physical start block and block count
    data[base + 8..base + 12].copy_from_slice(&start.to_be_bytes());
    data[base + 12..base + 16].copy_from_slice(&count.to_be_bytes());
    // Partition name (32 bytes) and type (32 bytes)
    let name_len = name.len().min(32);
    data[base + 16..base + 16 + name_len].copy_from_slice(&name[..name_len]);
    let type_len = ptype.len().min(32);
    data[base + 48..base + 48 + type_len].copy_from_slice(&ptype[..type_len]);
    // Logical byte offset (0) and length within the partition
    data[base + 0x50..base + 0x54].copy_from_slice(&0u32.to_be_bytes());
    data[base + 0x54..base + 0x58].copy_from_slice(&logical_length.to_be_bytes());
    // Status flags: bit 1 is the bootable bit, bit 5 means "has boot code"
    data[base + 0x58..base + 0x5c].copy_from_slice(&status.to_be_bytes());
    // Boot code start block and byte length
    data[base + 0x5c..base + 0x60].copy_from_slice(&boot_start.to_be_bytes());
    data[base + 0x60..base + 0x64].copy_from_slice(&boot_length.to_be_bytes());
    // Processor type (68000)
    data[base + 0x64..base + 0x68].copy_from_slice(&0u32.to_be_bytes());
}

impl DiskImage for VolumeDiskImage {
    fn byte_len(&self) -> usize {
        self.data.len()
    }

    fn read_bytes(&self, offset: usize, length: usize) -> Vec<u8> {
        self.data[offset..offset + length].to_vec()
    }

    fn write_bytes(&mut self, offset: usize, bytes: &[u8]) {
        // Only allow writes to the HFS partition to reach the in-memory copy;
        // these writes are intentionally not persisted back to the volume file.
        if offset >= VOLUME_START {
            self.data[offset..offset + bytes.len()].copy_from_slice(bytes);
        }
    }

    fn media_bytes(&self) -> Option<&[u8]> {
        Some(&self.data)
    }

    fn image_path(&self) -> Option<&Path> {
        Some(self.path.as_ref())
    }
}

#[cfg(test)]
mod volume_tests {
    use super::*;
    use std::io::Write;

    /// A tiny "volume" just big enough to hold an MDB with a volume name.
    fn tiny_volume() -> Vec<u8> {
        let mut v = vec![0u8; 8 * PARTITION_BLOCK];
        // HFS MDB signature at block 2
        v[0x400..0x402].copy_from_slice(b"BD");
        // Volume name: Pascal string at MDB + 0x24 (length), name at +0x25
        v[0x424] = 7;
        v[0x425..0x42c].copy_from_slice(b"TestVol");
        v
    }

    #[test]
    fn synthesized_partition_map_has_bootable_hfs_partition() {
        let dir = std::env::temp_dir().join(format!("snow-volume-test-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("volume.dsk");
        std::fs::write(&path, tiny_volume()).unwrap();

        let image = VolumeDiskImage::open(&path).unwrap();
        let data = image.data;

        // Driver Descriptor Map in block 0
        assert_eq!(&data[0..2], b"ER");
        let device_blocks = u32::from_be_bytes(data[0x04..0x08].try_into().unwrap());
        assert_eq!(device_blocks, 8 + 96 + 3); // volume + prefix + trailer

        // Each partition map entry
        for entry in 1..=3 {
            let base = entry * PARTITION_BLOCK;
            assert_eq!(&data[base..base + 2], b"PM");
            assert_eq!(u32::from_be_bytes(data[base + 4..base + 8].try_into().unwrap()), 3);
        }

        // HFS entry (block 3): status must include the bootable bit (0x02)
        let base = 3 * PARTITION_BLOCK;
        let status = u32::from_be_bytes(data[base + 0x58..base + 0x5c].try_into().unwrap());
        assert_eq!(status & 0x02, 0x02, "HFS partition is not marked bootable");
        assert_eq!(status, 0xb7);
        assert_eq!(&data[base + 48..base + 48 + 9], b"Apple_HFS");

        // Volume name was copied from the MDB
        assert_eq!(&data[base + 16..base + 16 + 7], b"TestVol");

        // Driver at block 64 and volume at block 96
        assert_eq!(&data[0x40 * PARTITION_BLOCK..0x40 * PARTITION_BLOCK + 2], &DRIVER[0..2]);
        assert_eq!(&data[VOLUME_START + 0x400..VOLUME_START + 0x402], b"BD");

        std::fs::remove_dir_all(&dir).unwrap();
    }

    /// Dump the synthesized prefix so it can be compared with djjr's output
    /// (run with `SNOW_DUMP_VOLUME_PREFIX=1`).
    #[test]
    #[ignore]
    fn dump_prefix() {
        if std::env::var_os("SNOW_DUMP_VOLUME_PREFIX").is_none() {
            return;
        }
        let path = std::path::Path::new(
            "/Volumes/Macs OS/1986 System Software 1.1 (3.2:5.3).app/Contents/mnvm_dat/disk1.dsk",
        );
        if !path.exists() {
            return;
        }
        let image = VolumeDiskImage::open(path).unwrap();
        let mut f = std::fs::File::create("/tmp/snow-volume-prefix.bin").unwrap();
        f.write_all(&image.data[..VOLUME_START]).unwrap();
    }
}

/// Dump the full synthesized image for byte-level comparison with djjr.
#[test]
#[ignore]
fn dump_full_image() {
    use std::io::Write;
    if std::env::var_os("SNOW_DUMP_VOLUME_PREFIX").is_none() {
        return;
    }
    let path = std::path::Path::new(
        "/Volumes/Macs OS/1986 System Software 1.1 (3.2:5.3).app/Contents/mnvm_dat/disk1.dsk",
    );
    if !path.exists() {
        return;
    }
    let image = VolumeDiskImage::open(path).unwrap();
    let mut f = std::fs::File::create("/tmp/snow-volume-full.bin").unwrap();
    f.write_all(&image.data).unwrap();
}
