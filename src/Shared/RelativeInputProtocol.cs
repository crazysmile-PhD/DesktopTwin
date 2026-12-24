using System;
using System.IO;

namespace DesktopTwin.Input
{
    internal enum InputOperation : byte { Heartbeat, Move, Button, Key, Wheel, ReleasePointer, Reset, Close }

    internal struct InputPacket
    {
        private const int MaxMovement = 1000000;
        private const int ExtendedKeyFlag = 0x100;
        internal readonly InputOperation Operation;
        internal readonly int X, Y;

        internal static bool IsValidMovement(int x, int y)
        {
            return x >= -MaxMovement && x <= MaxMovement && y >= -MaxMovement && y <= MaxMovement;
        }

        internal InputPacket(InputOperation operation, int x = 0, int y = 0)
        {
            Operation = operation;
            X = x;
            Y = y;
            switch (operation)
            {
                case InputOperation.Move:
                    if (!IsValidMovement(x, y)) throw new InvalidDataException("Movement exceeds protocol bounds.");
                    break;
                case InputOperation.Heartbeat:
                    if ((uint)x > 1) throw new InvalidDataException("Invalid input lease.");
                    break;
                case InputOperation.Button:
                    if (x < 1 || x > 5 || (uint)y > 1) throw new InvalidDataException("Invalid button transition.");
                    break;
                case InputOperation.Key:
                    var scan = x & ~ExtendedKeyFlag;
                    if (scan < 1 || scan > 0x7F || (uint)y > 1) throw new InvalidDataException("Invalid scan-code transition.");
                    break;
                case InputOperation.Wheel:
                    if ((uint)x > 1 || y < -120000 || y > 120000) throw new InvalidDataException("Invalid wheel event.");
                    break;
                case InputOperation.ReleasePointer:
                case InputOperation.Reset:
                case InputOperation.Close:
                    break;
                default:
                    throw new InvalidDataException("Unknown input operation.");
            }
        }
    }

    internal static class RelativeInputProtocol
    {
        internal const int Version = 1;
        internal const int PacketBytes = 9;
        internal const int StatusBytes = 36;
        internal const int LeaseMilliseconds = 1500;
        internal static InputPacket ReadPacket(Stream stream, byte[] buffer)
        {
            var offset = 0;
            while (offset < PacketBytes)
            {
                var read = stream.Read(buffer, offset, PacketBytes - offset);
                if (read == 0) throw new EndOfStreamException("Incomplete input packet.");
                offset += read;
            }
            return new InputPacket((InputOperation)buffer[0], ReadInt32(buffer, 1), ReadInt32(buffer, 5));
        }

        internal static void WritePacket(byte[] buffer, InputPacket packet)
        {
            buffer[0] = (byte)packet.Operation;
            WriteInt32(buffer, 1, packet.X);
            WriteInt32(buffer, 5, packet.Y);
        }

        internal static int ReadInt32(byte[] buffer, int offset)
        {
            return buffer[offset] | buffer[offset + 1] << 8 | buffer[offset + 2] << 16 | buffer[offset + 3] << 24;
        }

        internal static long ReadInt64(byte[] buffer, int offset)
        {
            return (uint)ReadInt32(buffer, offset) | (long)ReadInt32(buffer, offset + 4) << 32;
        }

        internal static void WriteInt32(byte[] buffer, int offset, int value)
        {
            buffer[offset] = (byte)value;
            buffer[offset + 1] = (byte)(value >> 8);
            buffer[offset + 2] = (byte)(value >> 16);
            buffer[offset + 3] = (byte)(value >> 24);
        }

        internal static void WriteInt64(byte[] buffer, int offset, long value)
        {
            WriteInt32(buffer, offset, (int)value);
            WriteInt32(buffer, offset + 4, (int)(value >> 32));
        }
    }
}
