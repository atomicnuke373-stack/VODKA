// SPDX-License-Identifier: GPL-3.0-or-later
// Builder only. Never include ZIP support or either input archive in the wizard.
using System;
using System.Collections.Generic;
using System.IO;
using System.IO.Compression;
using System.Linq;
using System.Text.RegularExpressions;

namespace VodkaPatch
{
    internal static class UpdateInputs
    {
        // The original public Windows archive, not a checkout or source archive.
        // https://github.com/atomicnuke373-stack/VODKA/releases/download/v0.9.3/vodka-win64.zip
        private const string OriginalDigest = "9CD6972E179DF46C66EFD991F93A2C70C234298C06D9C48804317A13BD427F99";
        private const int OriginalLength = 27690955;
        internal static readonly string[] Programs = { "vodka.exe", "vodka-launcher.exe" };

        private static byte[] Read(Stream input, long count)
        {
            if (count < 1 || count > 128 * 1024 * 1024) throw new InvalidDataException("Unexpected file length.");
            var bytes = new byte[(int)count];
            int n = 0;
            while (n < bytes.Length)
            {
                int got = input.Read(bytes, n, bytes.Length - n);
                if (got == 0) throw new InvalidDataException("Truncated input.");
                n += got;
            }
            if (input.ReadByte() != -1) throw new InvalidDataException("Unexpected trailing input.");
            return bytes;
        }

        private static Dictionary<string, byte[]> Load(string path, string digest, bool original)
        {
            byte[] bytes;
            using (var input = File.OpenRead(path))
            {
                if (original && input.Length != OriginalLength)
                    throw new InvalidDataException("Expected the original 0.9.3 Windows ZIP.");
                bytes = Read(input, input.Length);
            }
            return Verify(bytes, digest, original);
        }

        internal static Dictionary<string, byte[]> Verify(byte[] bytes, string digest, bool original)
        {
            if (original) digest = OriginalDigest;
            if ((original || digest != "preview") &&
                (!Regex.IsMatch(digest, @"\A[A-Fa-f0-9]{64}\z") ||
                 !String.Equals(Delta.Hash(bytes), digest, StringComparison.OrdinalIgnoreCase)))
                throw new InvalidDataException("Archive does not match the required SHA-256.");

            return Parse(bytes);
        }

        // Parse the exact bytes hashed above. Only fixed program names reach the disk.
        private static Dictionary<string, byte[]> Parse(byte[] bytes)
        {
            var result = new Dictionary<string, byte[]>(StringComparer.Ordinal);
            using (var archive = new ZipArchive(new MemoryStream(bytes, false), ZipArchiveMode.Read))
            {
                if (archive.Entries.Count != 199) throw new InvalidDataException("Unexpected Windows ZIP layout.");
                long total = 0;
                foreach (var entry in archive.Entries)
                {
                    if (entry.Length <= 0 || entry.Length > 128 * 1024 * 1024 || entry.Length > 256 * 1024 * 1024 - total)
                        throw new InvalidDataException("Unexpected expanded size.");
                    total += entry.Length;
                    if (result.ContainsKey(entry.FullName)) throw new InvalidDataException("Duplicate ZIP entry.");
                    using (var input = entry.Open()) result.Add(entry.FullName, Read(input, entry.Length));
                }
            }
            return result;
        }

        internal static void Check(Dictionary<string, byte[]> before, Dictionary<string, byte[]> after)
        {
            if (before.Count != 199 || before.Count != after.Count || !Programs.All(before.ContainsKey)
                || before.Keys.Count(k => k.StartsWith("shader-replace/", StringComparison.Ordinal)) != 184)
                throw new InvalidDataException("Unexpected update file inventory.");
            foreach (var item in before)
            {
                byte[] next;
                if (!after.TryGetValue(item.Key, out next))
                    throw new InvalidDataException("The Windows ZIPs have different entries.");
                if (Programs.Contains(item.Key) || item.Key == "CHANGELOG.md" || item.Key == "README.md") continue;
                if (!item.Value.SequenceEqual(next))
                    throw new InvalidDataException("A two-file update cannot carry a changed support file. Stop and review the full release.");
            }
        }

        private static void Stage(string where, Dictionary<string, byte[]> files)
        {
            if (Directory.Exists(where) || File.Exists(where)) throw new IOException("Staging folder already exists.");
            Directory.CreateDirectory(where);
            foreach (string name in Programs)
            {
                byte[] bytes = files[name];
                if (bytes.Length < 2 || bytes[0] != 'M' || bytes[1] != 'Z')
                    throw new InvalidDataException("Expected Windows programs.");
                using (var f = new FileStream(Path.Combine(where, name), FileMode.CreateNew, FileAccess.Write))
                    f.Write(bytes, 0, bytes.Length);
            }
        }

        internal static string[] Prepare(string original, string target, string from, string to, string digest)
        {
            var before = Load(original, null, true);
            var after = Load(target, digest, false);
            Check(before, after);
            Stage(from, before);
            Stage(to, after);
#if UNIVERSAL
            // Only names from the pinned archive, already checked byte-for-byte
            // against the new package, are copied to the isolated test fixture.
            // The update carries a short list of their hashes, never their bytes.
            using (var fs = new FileStream(Path.Combine(Path.GetDirectoryName(from), "shaders.txt"), FileMode.CreateNew))
            using (var writer = new StreamWriter(fs, System.Text.Encoding.ASCII))
                foreach (var file in before.Where(e => e.Key.StartsWith("shader-replace/", StringComparison.Ordinal)))
                {
                    string path = Path.Combine(from, file.Key);
                    Directory.CreateDirectory(Path.GetDirectoryName(path));
                    using (var shader = new FileStream(path, FileMode.CreateNew))
                        shader.Write(file.Value, 0, file.Value.Length);
                    writer.WriteLine("{0} {1} {2}", file.Key, file.Value.Length, Delta.Hash(file.Value));
                }
#endif
            return new[] { Delta.Hash(before[Programs[0]]), Delta.Hash(before[Programs[1]]),
                           Delta.Hash(after[Programs[0]]), Delta.Hash(after[Programs[1]]) };
        }
    }
}

