/*
 * PROJECT: Cult of the Lamb Multiplayer Mod
 * LICENSE: MIT (https://spdx.org/licenses/MIT)
 * PURPOSE: Sequence filtering for independent and split state streams.
 */
using System;
using System.Collections.Generic;
using System.IO;

namespace COTLMPServer.Messages
{
    /// <summary>
    /// A transport sequence numbers all messages, but freshness is local to a
    /// stream/entity. Do not drop an enemy update because a ping or another
    /// enemy's snapshot arrived first. Both ends filter before applying state
    /// (the server assigns new sequence numbers when it forwards).
    /// </summary>
    public sealed class SnapshotOrder
    {
        private const byte Position = 0, Enemy = 4, Hazard = 13, Puppet = 22, Cult = 29;
        private const int MaxTracked = 32768;
        private readonly Dictionary<(uint, byte, string, int), uint> latest =
            new Dictionary<(uint, byte, string, int), uint>();
        private readonly Queue<(uint, byte, string, int)> insertion =
            new Queue<(uint, byte, string, int)>();

        private static bool Newer(uint value, uint previous) => unchecked((int)(value - previous)) > 0;

        private bool IsNew((uint, byte, string, int) key, uint sequence) =>
            !latest.TryGetValue(key, out uint previous) || Newer(sequence, previous);

        private void Remember((uint, byte, string, int) key, uint sequence)
        {
            if (!IsNew(key, sequence))
                return;
            if (!latest.ContainsKey(key))
            {
                if (latest.Count >= MaxTracked)
                    latest.Remove(insertion.Dequeue());
                insertion.Enqueue(key);
            }
            latest[key] = sequence;
        }

        private bool Accept((uint, byte, string, int) key, uint sequence)
        {
            if (!IsNew(key, sequence))
                return false;
            Remember(key, sequence);
            return true;
        }

        private static uint ReadId(byte[] data, int offset) =>
            (uint)(data[offset] | (data[offset + 1] << 8) | (data[offset + 2] << 16) | (data[offset + 3] << 24));

        /// <param name="relayed">True for server-to-client data with a sender ID prefix.</param>
        /// <remarks>Preserves event order/contents, and only removes stale records from snapshots.
        /// Call once per incoming message, on a single reader. No wire-format changes.</remarks>
        public bool Filter(Message message, bool relayed)
        {
            byte[] data = message.Data;
            int offset = relayed ? sizeof(uint) : 0;
            uint source = relayed && data != null && data.Length >= sizeof(uint) ? ReadId(data, 0) : 0;
            if (message.Type == MessageType.PositionUpdate)
            {
                if (data == null || data.Length < offset + Vector3.SerializedSize)
                    return false;
                return Accept((source, Position, "", 0), message.Sequence);
            }

            // A transition or authoritative player state supersedes older motion,
            // but never causes unrelated snapshots or reliable events to be dropped.
            if (!relayed && message.Type == MessageType.Transition ||
                relayed && (message.Type == MessageType.PlayerLeft || message.Type == MessageType.StateUpdate)
                    && data != null && data.Length >= sizeof(uint))
            {
                Remember((source, Position, "", 0), message.Sequence);
                return true;
            }
            if (relayed && message.Type == MessageType.CustomAnimation && data != null && data.Length >= 8)
            {
                Remember((ReadId(data, 4), Position, "", 0), message.Sequence);
                return true;
            }
            if (message.Type != MessageType.Relay || data == null || data.Length <= offset)
                return true;
            byte kind = data[offset];
            if (kind == Puppet)
                return Accept((source, Puppet, "", 0), message.Sequence);
            if (kind != Enemy && kind != Hazard && kind != Cult)
                return true; // Includes individually numbered pings and all reliable events.

            // Enemy and hazard snapshots are already split into partial batches.
            // A newer batch is not necessarily a newer update for each entity.
            // Cult poses can also arrive as partial batches. Parse before committing
            // any sequence updates so a malformed packet cannot suppress future data.
            try
            {
                using (var stream = new MemoryStream(data, false))
                using (var reader = new BinaryReader(stream))
                {
                    stream.Position = offset + 1;
                    string place = kind == Cult ? "" : reader.ReadString();
                    int countOffset = (int)stream.Position;
                    int count = kind == Cult ? reader.ReadUInt16() : reader.ReadByte();
                    int minimum = kind == Enemy ? 26 : kind == Hazard ? 28 : 19;
                    if (count > (stream.Length - stream.Position) / minimum)
                        return false;
                    if (count == 0)
                        return stream.Position == stream.Length;
                    var kept = new List<((uint, byte, string, int) Key, int Start, int Length)>(count);
                    for (int i = 0; i < count; ++i)
                    {
                        int start = (int)stream.Position;
                        int id = reader.ReadInt32();
                        if (kind == Cult)
                            reader.ReadByte(); // follower location
                        int floats = kind == Enemy ? 5 : kind == Hazard ? 6 : 3;
                        for (int j = 0; j < floats; j++)
                            reader.ReadSingle();
                        if (kind != Hazard)
                        {
                            reader.ReadString(); // animation
                            reader.ReadBoolean();
                        }
                        var key = (source, kind, place, id);
                        if (IsNew(key, message.Sequence))
                            kept.Add((key, start, (int)stream.Position - start));
                    }
                    if (stream.Position != stream.Length || kept.Count == 0)
                        return false;
                    foreach (var entry in kept)
                        Remember(entry.Key, message.Sequence);
                    if (kept.Count != count)
                    {
                        using (var output = new MemoryStream(data.Length))
                        using (var writer = new BinaryWriter(output))
                        {
                            writer.Write(data, 0, countOffset);
                            if (kind == Cult)
                                writer.Write((ushort)kept.Count);
                            else
                                writer.Write((byte)kept.Count);
                            foreach (var entry in kept)
                                writer.Write(data, entry.Start, entry.Length);
                            message.Data = output.ToArray();
                        }
                    }
                    return true;
                }
            }
            catch (Exception e) when (e is IOException || e is ArgumentException || e is FormatException)
            {
                return false;
            }
        }
    }
}
