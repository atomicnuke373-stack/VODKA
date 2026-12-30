// SPDX-License-Identifier: GPL-3.0-or-later
using System;
using System.Collections.Generic;
using System.IO;
using System.Linq;
using System.Reflection;
using System.Text;
using System.Text.RegularExpressions;

namespace VodkaPatch
{
    // The index travels from the read-only probe back to the transaction.
    // Even the two editions displaying the same version are different pairs.
    internal sealed class Source
    {
        internal readonly string Version;
        internal readonly int[] Lengths;
        internal readonly string[] Hashes;

        private Source(string version, int engineSize, string engine, int launcherSize, string launcher)
        {
            Version = version;
            Lengths = new[] { engineSize, launcherSize };
            Hashes = new[] { engine, launcher };
        }

        // Keep in sync with Update.nsh. The 0.9.2 pins are from the 0.9.3 packer.
        internal static readonly Source[] All = {
            new Source("0.9.2", 44504576, "286FD48DE30C2EE1638CFD88CF37002E3E44A0B69317090CFB2F46845283426D",
                21630976, "8494B6703596CBD0FC3E9E8FF5F7E90700C17421B4F497BA488239847042328A"),
            new Source("0.9.3", Source093.EngineSize, Source093.EarlyEngine,
                Source093.EarlyLauncherSize, Source093.EarlyLauncher),
            new Source("0.9.3", Source093.EngineSize, Source093.Engine,
                Source093.LauncherSize, Source093.Launcher),
            new Source("0.9.4", 42906624, "67AAA77AB39F6D7121878300B232750385B0EFA3BEC5E6A9D6FABB464751ADEE",
                26492416, "ECE502439818A4E7262EECD28C6E5EC4009245A9A45193630B6BC5CCA112539D"),
            new Source("0.9.5", 44202496, "53D0A9BD9C0999C9F4E5B389C5EBC4C446D9F86E57A0134312F9B2E9BECD3B20",
                26627072, "CA160CB8C8B0DCAFF7A79C74D923DDBE8190B9E9D1478D56E6200871AB291E15")
        };
    }

    internal sealed class Member
    {
        internal readonly string Name, OldHash, NewHash;
        internal readonly int OldLength, NewLength;
        private readonly byte[] target;

        internal Member(Source source, int index, string name, byte[] bytes, string digest)
        {
            Name = name;
            OldHash = source.Hashes[index];
            OldLength = source.Lengths[index];
            target = bytes;
            NewHash = digest;
            NewLength = bytes.Length;
        }

        internal byte[] Upgrade(byte[] old)
        {
            if (old.Length != OldLength || Delta.Hash(old) != OldHash)
                throw new InvalidDataException("Expected a matching original VODKA file.");
            return target;
        }
    }

    internal sealed class Pair
    {
        internal readonly string BuildId;
        internal readonly Member[] Members;
        private Pair(string build, Member[] members) { BuildId = build; Members = members; }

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

        private static string[] Lines(string name)
        {
            return Encoding.ASCII.GetString(Embedded(name)).Replace("\r\n", "\n").TrimEnd('\n').Split('\n');
        }

        // Allocate and verify only one pair even when probing all five editions.
        private static readonly Lazy<Pair[]> Pairs = new Lazy<Pair[]>(Load);
        internal static Pair Open(int index) { return Pairs.Value[index]; }

        private static Pair[] Load()
        {
            string[] rows = Lines("pair.txt");
            if (rows.Length != 3 || !Regex.IsMatch(rows[0], @"\A[0-9a-f]{12}-[0-9]{14}\z"))
                throw new InvalidDataException("The update metadata is incomplete.");
            var pairs = Source.All.Select(s => new Pair(rows[0], new Member[2])).ToArray();
            string[] names = { "vodka.exe", "vodka-launcher.exe" };
            for (int i = 0; i < names.Length; ++i)
            {
                string[] row = rows[i + 1].Split(' ');
                byte[] bytes = Embedded(names[i]);
                if (row.Length != 3 || row[0] != names[i] || row[1] != bytes.Length.ToString() ||
                    row[2] != Delta.Hash(bytes) || Source.All.Any(s => s.Hashes[i] == row[2]))
                    throw new InvalidDataException("The embedded update is damaged.");
                for (int j = 0; j < pairs.Length; ++j)
                    pairs[j].Members[i] = new Member(Source.All[j], i, names[i], bytes, row[2]);
            }
            return pairs;
        }

        private const string ShaderName =
            @"[0-9a-f]{16}\.(compute|mesh|pixel|vertex)\.(dxil|views|interface|cbvs|srvs|tsrvs|tuavs)";

        // The pack digest cannot see additional shaders the runtime could load.
        // Check names only in these two folders. Leave unrelated notes alone.
        private static void CheckNames(string root, string relative, HashSet<string> expected)
        {
            foreach (string path in Directory.EnumerateFileSystemEntries(Path.Combine(root, relative)))
            {
                string name = Path.GetFileName(path);
                if (expected.Remove(relative + "/" + name)) continue;
                if (name.Equals(".shader-pack-version", StringComparison.OrdinalIgnoreCase) ||
                    Regex.IsMatch(name, @"\A" + ShaderName + @"\z", RegexOptions.IgnoreCase | RegexOptions.CultureInvariant))
                    throw new InvalidDataException("Unexpected shader pack member.");
            }
        }

        internal static void CheckShaders(string root)
        {
            string[] rows = Lines("shaders.txt");
            var seen = new HashSet<string>(StringComparer.OrdinalIgnoreCase);
            string folder = Path.Combine(root, "shader-replace");
            if (rows.Length != 184 || !Engine.Present(folder, true) ||
                !Engine.Present(Path.Combine(folder, "nvidia-od"), true))
                throw new InvalidDataException("Missing shader pack.");
            foreach (string line in rows)
            {
                string[] row = line.Split(' ');
                if (row.Length != 3 || !seen.Add(row[0]) ||
                    !Regex.IsMatch(row[0], @"\Ashader-replace/(nvidia-od/)?" + ShaderName + @"\z"))
                    throw new InvalidDataException("Invalid shader list.");
                string path = Path.Combine(root, row[0]);
                if (!Engine.Present(path, false)) throw new InvalidDataException("Missing replacement shader.");
                using (var f = new FileStream(path, FileMode.Open, FileAccess.Read, FileShare.Read))
                using (var reader = new BinaryReader(f))
                    if (f.Length.ToString() != row[1] || f.Length > 128 * 1024 * 1024 ||
                        Delta.Hash(reader.ReadBytes((int)f.Length)) != row[2])
                        throw new InvalidDataException("Unexpected replacement shader.");
            }
            CheckNames(root, "shader-replace", seen);
            CheckNames(root, "shader-replace/nvidia-od", seen);
            if (seen.Count != 0) throw new InvalidDataException("Incomplete shader pack.");
        }
    }
}
