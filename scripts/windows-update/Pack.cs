// SPDX-License-Identifier: GPL-3.0-or-later
using System;
using System.IO;
using System.Diagnostics;
using System.Linq;
using System.Collections.Generic;
using System.Text.RegularExpressions;
using System.Text;

namespace VodkaPatch
{
    internal static class Pack
    {
        private static string Identity(byte[] contents)
        {
            var text = Encoding.ASCII.GetString(contents);
            return Regex.Matches(text, @"VODKA-BUILD-ID:([0-9a-f]{12}-\d{14});")
                .Cast<Match>().Select(m => m.Groups[1].Value).Distinct().Single();
        }

        private static readonly string[] Names = UpdateInputs.Programs;

        private static void Main(string[] args)
        {
            bool preview = args.Length == 5 && args[4] == "preview";
            if (!preview && (args.Length != 7 || args.Skip(4).Any(s => !Regex.IsMatch(s, @"\A[0-9a-fA-F]{64}\z"))))
                throw new ArgumentException("Expected both ZIPs, staging folder, build ID and either preview or all three target hashes.");
            string output = args[2], build = args[3];
            if (!Regex.IsMatch(build, @"\A[0-9a-f]{12}-[0-9]{14}\z"))
                throw new ArgumentException("Expected a specific target build ID.");

#if UNIVERSAL
            const string version = "0.9.5";
#else
            const string version = "0.9.4";
#endif
            string from = Path.Combine(output, "source-0.9.3"), to = Path.Combine(output, "target-" + version);
            string[] hashes = UpdateInputs.Prepare(args[0], args[1], from, to, args[4]);
            if (FileVersionInfo.GetVersionInfo(Path.Combine(from, Names[1])).ProductVersion != "0.9.3" ||
                FileVersionInfo.GetVersionInfo(Path.Combine(to, Names[1])).ProductVersion != version)
                throw new InvalidDataException("Launcher versions do not match the requested update.");

            // Verify both pairs completely before writing any update metadata.
            var sources = new byte[Names.Length][];
            var targets = new byte[Names.Length][];
            string oldBuild = null;
            for (int i = 0; i < Names.Length; ++i)
            {
                sources[i] = File.ReadAllBytes(Path.Combine(from, Names[i]));
                targets[i] = File.ReadAllBytes(Path.Combine(to, Names[i]));
                if (Delta.Hash(sources[i]) != hashes[i] || Delta.Hash(targets[i]) != hashes[i + 2])
                    throw new InvalidDataException("A staged executable changed.");
                if (!preview && !String.Equals(args[5 + i], hashes[i + 2], StringComparison.OrdinalIgnoreCase))
                    throw new InvalidDataException("Release hash mismatch for " + Names[i]);
                string sourceId = Identity(sources[i]);
                if (i == 0) oldBuild = sourceId;
                if (sourceId != oldBuild || Identity(targets[i]) != build || build == oldBuild)
                    throw new InvalidDataException("Mismatched executable build IDs.");
            }
            string launcher = Encoding.ASCII.GetString(targets[1]);
            if (launcher.Contains("local.1") && launcher.Contains("Local preview builds have no update channel"))
                throw new InvalidDataException("Rebuild the launcher without VODKA_LOCAL_PREVIEW.");

            var payload = new List<string> { build };
            if (hashes[0] != Source093.Engine || hashes[1] != Source093.Launcher)
                throw new InvalidDataException("Unexpected 0.9.3 base files.");
            for (int i = 0; i < Names.Length; ++i)
            {
                string name = Names[i];
                byte[] target = targets[i];
#if UNIVERSAL
                int pe = target.Length < 64 ? -1 : BitConverter.ToInt32(target, 60);
                if (pe < 64 || pe > target.Length - 6 || BitConverter.ToUInt32(target, pe) != 0x4550 ||
                    BitConverter.ToUInt16(target, pe + 4) != 0x8664)
                    throw new InvalidDataException("Both new programs must be Windows x64 executables.");
                payload.Add(String.Join(" ", name, target.Length, hashes[i + 2]));
#else
                // NSIS compresses the new launcher once. Both 0.9.3 editions
                // can use it offline without carrying two large deltas.
                if (i == 1)
                {
                    using (var f = new FileStream(Path.Combine(output, "launcher.payload"), FileMode.CreateNew))
                        f.Write(target, 0, target.Length);
                    payload.Add(String.Join(" ", name, sources[i].Length, hashes[i], target.Length,
                        hashes[i + 2], target.Length, hashes[i + 2]));
                    continue;
                }
                byte[] source = Source093.Dictionary(sources[i]);
                byte[] patch = null;
                // SDK SET_EXECUTABLES_1 and RAW_ONLY. Select by actual size after decoding both.
                foreach (long kind in new long[] { 15, 1 })
                {
                    byte[] attempt;
                    try { attempt = Delta.Make(source, target, kind); }
                    catch (System.ComponentModel.Win32Exception err) { Console.WriteLine("{0} {1} {2}", kind, err.NativeErrorCode, err.Message); if (kind == 1) throw; continue; }
                    if (!Delta.Apply(source, attempt, target.Length).SequenceEqual(target))
                        throw new InvalidDataException("Patch did not round-trip.");
                    Console.WriteLine("{0} mode {1} produced {2} bytes", name, kind, attempt.Length);
                    if (patch == null || patch.Length > attempt.Length) patch = attempt;
                }
                if (patch.Length >= target.Length) throw new InvalidDataException("Delta is larger than the executable.");
                using (var f = new FileStream(Path.Combine(output, name + ".delta"), FileMode.CreateNew))
                    f.Write(patch, 0, patch.Length);
                payload.Add(String.Join(" ", name, source.Length, hashes[i], target.Length, hashes[i + 2],
                    patch.Length, Delta.Hash(patch)));
#endif
            }
            using (var file = new FileStream(Path.Combine(output, "pair.txt"), FileMode.CreateNew))
            using (var writer = new StreamWriter(file, Encoding.ASCII))
                foreach (var row in payload) writer.WriteLine(row);
        }
    }
}
