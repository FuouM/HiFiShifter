/**
 * A minimal zip writer (PKWARE APPNOTE 6.3): stored entries, a CRC-32 each, UTF-8 names, DOS
 * timestamps. The Rust bundles go through the `zip` crate with deflate; the contents are what
 * the readers rely on, not the compression, so the TS backend stores them uncompressed.
 */

const CRC_TABLE = (() => {
    const table = new Uint32Array(256);
    for (let n = 0; n < 256; n++) {
        let c = n;
        for (let k = 0; k < 8; k++) c = c & 1 ? 0xedb88320 ^ (c >>> 1) : c >>> 1;
        table[n] = c >>> 0;
    }
    return table;
})();

/** CRC-32 (IEEE 802.3), as zip stores it. */
export function crc32(bytes: Uint8Array): number {
    let c = 0xffffffff;
    for (const b of bytes) c = CRC_TABLE[(c ^ b) & 0xff] ^ (c >>> 8);
    return (c ^ 0xffffffff) >>> 0;
}

/** A local date and time, as zip's DOS fields hold it (years 1980..2107, even seconds). */
export interface ZipTime {
    year: number;
    month: number;
    day: number;
    hour: number;
    minute: number;
    second: number;
}

/** `[time, date]` in MS-DOS format; dates outside 1980..2107 are clamped. */
export function dosDateTime(t: ZipTime): [number, number] {
    const year = Math.min(Math.max(t.year, 1980), 2107);
    const time = (t.hour << 11) | (t.minute << 5) | (t.second >> 1);
    const date = ((year - 1980) << 9) | (t.month << 5) | t.day;
    return [time, date];
}

export interface ZipEntry {
    name: string;
    data: Uint8Array;
}

const MAX_U16 = 0xffff;
const MAX_U32 = 0xffffffff;

/** The archive of `entries`, in order. Throws past zip32's limits (no zip64 here). */
export function writeZip(entries: readonly ZipEntry[], time: ZipTime): Uint8Array {
    if (entries.length > MAX_U16) throw new Error("too many zip entries");
    const [dosTime, dosDate] = dosDateTime(time);
    const enc = new TextEncoder();
    const locals: Uint8Array[] = [];
    const centrals: Uint8Array[] = [];
    let offset = 0;
    for (const entry of entries) {
        const name = enc.encode(entry.name);
        if (name.length > MAX_U16) throw new Error(`zip entry name too long: ${entry.name}`);
        const size = entry.data.length;
        const crc = crc32(entry.data);
        if (size > MAX_U32 || offset > MAX_U32) throw new Error("zip archive too large");

        const local = new Uint8Array(30 + name.length + size);
        const lv = new DataView(local.buffer);
        lv.setUint32(0, 0x04034b50, true);
        lv.setUint16(4, 20, true); // version needed: 2.0
        lv.setUint16(6, 0x0800, true); // UTF-8 names
        lv.setUint16(8, 0, true); // stored
        lv.setUint16(10, dosTime, true);
        lv.setUint16(12, dosDate, true);
        lv.setUint32(14, crc, true);
        lv.setUint32(18, size, true);
        lv.setUint32(22, size, true);
        lv.setUint16(26, name.length, true);
        lv.setUint16(28, 0, true);
        local.set(name, 30);
        local.set(entry.data, 30 + name.length);
        locals.push(local);

        const central = new Uint8Array(46 + name.length);
        const cv = new DataView(central.buffer);
        cv.setUint32(0, 0x02014b50, true);
        cv.setUint16(4, (3 << 8) | 20, true); // made by: Unix, 2.0
        cv.setUint16(6, 20, true);
        cv.setUint16(8, 0x0800, true);
        cv.setUint16(10, 0, true);
        cv.setUint16(12, dosTime, true);
        cv.setUint16(14, dosDate, true);
        cv.setUint32(16, crc, true);
        cv.setUint32(20, size, true);
        cv.setUint32(24, size, true);
        cv.setUint16(28, name.length, true);
        cv.setUint32(38, (0o100644 << 16) >>> 0, true); // external attributes: rw-r--r--
        cv.setUint32(42, offset, true);
        central.set(name, 46);
        centrals.push(central);
        offset += local.length;
    }
    const centralSize = centrals.reduce((acc, c) => acc + c.length, 0);
    if (offset + centralSize > MAX_U32) throw new Error("zip archive too large");
    const end = new Uint8Array(22);
    const ev = new DataView(end.buffer);
    ev.setUint32(0, 0x06054b50, true);
    ev.setUint16(8, entries.length, true);
    ev.setUint16(10, entries.length, true);
    ev.setUint32(12, centralSize, true);
    ev.setUint32(16, offset, true);

    const out = new Uint8Array(offset + centralSize + end.length);
    let at = 0;
    for (const part of [...locals, ...centrals, end]) {
        out.set(part, at);
        at += part.length;
    }
    return out;
}
