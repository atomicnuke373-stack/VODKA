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

        // The installed 0.9.2 pair is bound to byte identity, independently of its version text.
        private static readonly string[] Hashes = {
            "286FD48DE30C2EE1638CFD88CF37002E3E44A0B69317090CFB2F46845283426D",
            "8494B6703596CBD0FC3E9E8FF5F7E90700C17421B4F497BA488239847042328A"
        };
        private static readonly string[] Names = { "vodka.exe", "vodka-launcher.exe" };

        private static void Main(string[] args)
        {
            if (args.Length != 4) throw new ArgumentException("Expected 0.9.2 folder, target folder, output folder and target build ID.");
            string from = args[0], to = args[1], output = args[2], build = args[3];
            if (!Regex.IsMatch(build, @"\A[0-9a-f]{12}-\d{14}\z"))
                throw new ArgumentException("Expected a specific target build ID.");
            if (FileVersionInfo.GetVersionInfo(Path.Combine(from, Names[1])).ProductVersion != "0.9.2" ||
                FileVersionInfo.GetVersionInfo(Path.Combine(to, Names[1])).ProductVersion != "0.9.3")
                throw new InvalidDataException("Launcher versions do not match the requested update.");
            var payload = new List<string> { build };
            string oldBuild = null;
            for (int i = 0; i < Names.Length; ++i)
            {
                string name = Names[i];
                byte[] source = File.ReadAllBytes(Path.Combine(from, name));
                if (Delta.Hash(source) != Hashes[i]) throw new InvalidDataException("Unrecognized 0.9.2 file " + name);
                byte[] target = File.ReadAllBytes(Path.Combine(to, name));
                if (i == 0) oldBuild = Identity(source);
                if (Identity(source) != oldBuild || Identity(target) != build || build == oldBuild)
                    throw new InvalidDataException("Mismatched executable build IDs.");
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
                payload.Add(String.Join(" ", name, source.Length, Hashes[i], target.Length, Delta.Hash(target),
                    patch.Length, Delta.Hash(patch)));
            }
            using (var file = new FileStream(Path.Combine(output, "pair.txt"), FileMode.CreateNew))
            using (var writer = new StreamWriter(file, Encoding.ASCII))
                foreach (var row in payload) writer.WriteLine(row);
        }
    }
}
