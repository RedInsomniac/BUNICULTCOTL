// MultiCult — Independent online co-op fork for Cult of the Lamb (MIT License)
// Zero-allocation little-endian batch framing over caller-owned byte[] buffers.
// Strictly separate from MCP2 wire framing (C# never parses MCP2 gameplay packets).

using System;

namespace MultiCult.Bridge
{
    public struct BatchRecordView
    {
        public McRecordKind Kind;
        public ushort Flags;
        public byte[] Buffer;
        public int Offset;
        public int Length;
    }

    public sealed class BatchWriter
    {
        private readonly byte[] _buf;
        private readonly uint _maxBytes;
        private readonly uint _maxRecords;
        private int _pos;
        private uint _count;

        public BatchWriter(byte[] buffer, uint maxBytes = McAbi.DefaultBatchBytes, uint maxRecords = McAbi.DefaultBatchRecords)
        {
            if (buffer == null) throw new ArgumentNullException(nameof(buffer));
            if (buffer.Length < 4) throw new ArgumentOutOfRangeException(nameof(buffer), "Buffer must hold at least 4-byte record count.");
            _buf = buffer;
            _maxBytes = Math.Min((uint)buffer.Length, Math.Min(maxBytes, McAbi.MaxBatchBytes));
            _maxRecords = Math.Min(maxRecords, McAbi.MaxBatchRecords);
            Reset();
        }

        public byte[] Buffer => _buf;
        public int Length => _pos;
        public uint RecordCount => _count;

        public void Reset()
        {
            _pos = 4;
            _count = 0;
            WriteU32LE(_buf, 0, 0u);
        }

        public bool TryWriteRecord(McRecordKind kind, ushort flags, byte[] payload, int payloadOffset, int payloadLength)
        {
            if (_count >= _maxRecords)
                return false;
            if (payloadLength < 0)
                return false;
            if (payloadLength > 0 && (payload == null || payloadOffset < 0 || payloadOffset + payloadLength > payload.Length))
                return false;

            long needed = (long)_pos + 8L + payloadLength;
            if (needed > _maxBytes)
                return false;

            WriteU16LE(_buf, _pos, (ushort)kind);
            WriteU16LE(_buf, _pos + 2, flags);
            WriteU32LE(_buf, _pos + 4, (uint)payloadLength);
            if (payloadLength > 0)
                System.Buffer.BlockCopy(payload, payloadOffset, _buf, _pos + 8, payloadLength);

            _pos += 8 + payloadLength;
            _count++;
            WriteU32LE(_buf, 0, _count);
            return true;
        }

        private static void WriteU16LE(byte[] dst, int offset, ushort v)
        {
            dst[offset] = (byte)(v & 0xFF);
            dst[offset + 1] = (byte)((v >> 8) & 0xFF);
        }

        private static void WriteU32LE(byte[] dst, int offset, uint v)
        {
            dst[offset] = (byte)(v & 0xFF);
            dst[offset + 1] = (byte)((v >> 8) & 0xFF);
            dst[offset + 2] = (byte)((v >> 16) & 0xFF);
            dst[offset + 3] = (byte)((v >> 24) & 0xFF);
        }
    }

    public struct BatchReader
    {
        private readonly byte[] _buf;
        private readonly int _length;
        private readonly uint _recordCount;
        private int _pos;
        private uint _index;

        private BatchReader(byte[] buf, int length, uint recordCount)
        {
            _buf = buf;
            _length = length;
            _recordCount = recordCount;
            _pos = 4;
            _index = 0;
        }

        public uint RecordCount => _recordCount;

        public static bool TryCreate(byte[] buffer, int length, uint maxRecords, out BatchReader reader)
        {
            reader = default;
            if (buffer == null || length < 4 || length > buffer.Length)
                return false;

            uint count = ReadU32LE(buffer, 0);
            if (count > maxRecords || count > McAbi.MaxBatchRecords)
                return false;

            reader = new BatchReader(buffer, length, count);
            return true;
        }

        public bool TryReadNext(out BatchRecordView record)
        {
            record = default;
            if (_index >= _recordCount)
                return false;
            if (_pos + 8 > _length)
                return false;

            ushort kind = ReadU16LE(_buf, _pos);
            ushort flags = ReadU16LE(_buf, _pos + 2);
            uint payloadLen = ReadU32LE(_buf, _pos + 4);
            long nextPos = (long)_pos + 8L + payloadLen;
            if (nextPos > _length)
                return false;

            record = new BatchRecordView
            {
                Kind = (McRecordKind)kind,
                Flags = flags,
                Buffer = _buf,
                Offset = _pos + 8,
                Length = (int)payloadLen
            };

            _pos = (int)nextPos;
            _index++;
            return true;
        }

        private static ushort ReadU16LE(byte[] src, int offset) =>
            (ushort)(src[offset] | (src[offset + 1] << 8));

        private static uint ReadU32LE(byte[] src, int offset) =>
            (uint)(src[offset]
                | (src[offset + 1] << 8)
                | (src[offset + 2] << 16)
                | (src[offset + 3] << 24));
    }
}
