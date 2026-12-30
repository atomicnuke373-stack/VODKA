// SPDX-License-Identifier: GPL-3.0-or-later
using System;
using System.IO;
using System.Linq;
using System.Reflection;
using System.Text;
using System.Text.RegularExpressions;

namespace VodkaPatch
{
    internal sealed class Member
    {
        public readonly string Name, OldHash, NewHash;
        public readonly int OldLength, NewLength;
        private readonly byte[] patch;

        internal Member(string[] row, string name, byte[] delta, bool early)
        {
            if (row.Length != 7 || row[0] != name ||
                !Regex.IsMatch(row[2], @"\A[A-F0-9]{64}\z") || !Regex.IsMatch(row[4], @"\A[A-F0-9]{64}\z") ||
                row[2] == row[4] || row[6] != Delta.Hash(delta) || Length(row[5]) != delta.Length)
                throw new InvalidDataException("The embedded update is damaged. Download it again.");
            bool engine = name == "vodka.exe";
            Name = name; NewHash = row[4]; patch = delta;
            NewLength = Length(row[3]);
            if (row[2] != (engine ? Source093.Engine : Source093.Launcher) ||
                Length(row[1]) != (engine ? Source093.EngineSize : Source093.LauncherSize) ||
                (!engine && (NewLength != delta.Length || NewHash != row[6])))
                throw new InvalidDataException("Invalid VODKA update sources.");
            OldHash = early ? (engine ? Source093.EarlyEngine : Source093.EarlyLauncher) : row[2];
            OldLength = early && !engine ? Source093.EarlyLauncherSize : Length(row[1]);
        }

        private static int Length(string s)
        {
            int n;
            if (!Int32.TryParse(s, out n) || n <= 0 || n > 128 * 1024 * 1024)
                throw new InvalidDataException("Unexpected file size.");
            return n;
        }

        internal byte[] Upgrade(byte[] old)
        {
            if (old.Length != OldLength || Delta.Hash(old) != OldHash)
                throw new InvalidDataException("This update needs the original VODKA 0.9.3 files.");
            byte[] updated = Name == "vodka.exe"
                ? Delta.Apply(Source093.Dictionary(old), patch, NewLength)
                : patch;
            if (Delta.Hash(updated) != NewHash)
                throw new InvalidDataException("The reconstructed file failed verification.");
            return updated;
        }
    }

    internal sealed class Pair
    {
        internal readonly string BuildId;
        internal readonly Member[] Members;
        private Pair(string text, Func<string, byte[]> load, bool early)
        {
            string[] rows = text.Replace("\r\n", "\n").TrimEnd('\n').Split('\n');
            if (rows.Length != 3 || !Regex.IsMatch(rows[0], @"\A[0-9a-f]{12}-\d{14}\z"))
                throw new InvalidDataException("The update metadata is incomplete.");
            BuildId = rows[0];
            Members = new [] { "vodka.exe", "vodka-launcher.exe" }.Select((name, index) =>
                new Member(rows[index + 1].Split(' '), name,
                    load(index == 0 ? "vodka.exe.delta" : "launcher.payload"), early)).ToArray();
        }

        private static byte[] Embedded(string name)
        {
            using (var input = Assembly.GetExecutingAssembly().GetManifestResourceStream(name))
            {
                if (input == null || input.Length == 0 || input.Length > 128 * 1024 * 1024)
                    throw new InvalidDataException("A part of the update is missing.");
                using (var reader = new BinaryReader(input))
                    return reader.ReadBytes(checked((int)input.Length));
            }
        }

        internal static Pair Open(bool early = false)
        {
            return new Pair(Encoding.ASCII.GetString(Embedded("pair.txt")), Embedded, early);
        }
    }
}
