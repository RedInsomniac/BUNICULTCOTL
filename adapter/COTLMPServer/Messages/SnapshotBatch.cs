/*
 * PROJECT: Cult of the Lamb Multiplayer Mod
 * LICENSE: MIT (https://spdx.org/licenses/MIT)
 * PURPOSE: Split current-state snapshots into small independently useful datagrams.
 */
using System;
using System.Collections.Generic;
using System.IO;

namespace COTLMPServer.Messages
{
    public static class SnapshotBatch
    {
        // SteamBridge's threshold is 1100 raw bytes. Reserve the 16-byte
        // message header, 4-byte forwarded sender ID, and headroom.
        public const int PayloadLimit = 1000;

        /// <summary>Keep the original payload format; every packet has its own count.
        /// A single unusually long record is sent intact (reliable fallback).</summary>
        public static void Send<T>(IEnumerable<T> records, Action<BinaryWriter> prefix,
            bool wideCount, Action<BinaryWriter, T> writeRecord, Action<byte[]> emit, bool emitEmpty = false)
        {
            using (var packet = new MemoryStream())
            using (var writer = new BinaryWriter(packet))
            using (var record = new MemoryStream())
            using (var recordWriter = new BinaryWriter(record))
            {
                prefix(writer);
                int countOffset = (int)packet.Position;
                int countWidth = wideCount ? 2 : 1;
                int count = 0, maxCount = wideCount ? ushort.MaxValue : byte.MaxValue;
                if (wideCount) writer.Write((ushort)0); else writer.Write((byte)0);
                int initial = (int)packet.Position;

                Action flush = () =>
                {
                    packet.Position = countOffset;
                    if (wideCount) writer.Write((ushort)count); else writer.Write((byte)count);
                    emit(packet.ToArray());
                    packet.SetLength(initial);
                    packet.Position = initial;
                    count = 0;
                };

                bool any = false;
                foreach (var item in records)
                {
                    any = true;
                    record.SetLength(0);
                    record.Position = 0;
                    writeRecord(recordWriter, item);
                    if (count != 0 && (count == maxCount || packet.Length + record.Length > PayloadLimit))
                        flush();
                    writer.Write(record.GetBuffer(), 0, (int)record.Length);
                    ++count;
                }
                if (count != 0 || !any && emitEmpty)
                    flush();
            }
        }
    }
}
