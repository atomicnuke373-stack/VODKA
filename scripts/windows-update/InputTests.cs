// SPDX-License-Identifier: GPL-3.0-or-later
// Synthetic archives only. No installed files, real game data or driver state.
using System;
using System.Collections.Generic;
using System.IO;
using System.IO.Compression;
using System.Linq;

namespace VodkaPatch
{
    internal static class InputTests
    {
        private static void Reject(Action test, string name)
        {
            try { test(); }
            catch (InvalidDataException) { return; }
            throw new Exception("Accepted " + name);
        }

        private static byte[] Fixture(IEnumerable<string> names, string empty)
        {
            using (var stream = new MemoryStream())
            {
                using (var zip = new ZipArchive(stream, ZipArchiveMode.Create, true))
                    foreach (string name in names)
                        using (var entry = zip.CreateEntry(name).Open())
                            if (name != empty) entry.WriteByte(1);
                return stream.ToArray();
            }
        }

        private static void Main()
        {
            Reject(() => Source093.Dictionary(new byte[4]), "unknown compression dictionary");
            var names = new[] { "vodka.exe", "vodka-launcher.exe", "README.md", "CHANGELOG.md", "LICENSE" }
                .Concat(Enumerable.Range(0, 10).Select(n => "support/" + n))
                .Concat(Enumerable.Range(0, 184).Select(n => "shader-replace/" + n)).ToArray();
            byte[] zip = Fixture(names, null);
            var original = UpdateInputs.Verify(zip, Delta.Hash(zip).ToLowerInvariant(), false);
            var changed = UpdateInputs.Verify(zip, "preview", false);
            foreach (string name in names.Take(4)) changed[name] = new byte[] { 2 };
            UpdateInputs.Check(original, changed);

            Reject(() => UpdateInputs.Verify(zip, "preview", true), "unpinned original");
            Reject(() => UpdateInputs.Verify(zip, new string('0', 64), false), "wrong target digest");
            Reject(() => UpdateInputs.Verify(zip, "PREVIEW", false), "invalid target digest");
            Reject(() => UpdateInputs.Verify(Fixture(names.Skip(1), null), "preview", false), "short inventory");
            Reject(() => UpdateInputs.Verify(Fixture(names, "LICENSE"), "preview", false), "empty file");
            Reject(() => UpdateInputs.Verify(Fixture(names.Skip(1).Concat(new[] { names[1] }), null),
                "preview", false), "duplicate name");
            foreach (string key in names.Skip(4))
            {
                changed[key] = new byte[] { 3 };
                Reject(() => UpdateInputs.Check(original, changed), "changed " + key);
                changed[key] = original[key];
            }
            changed.Remove(names[0]);
            Reject(() => UpdateInputs.Check(original, changed), "missing engine");
            foreach (string unexpected in new[] { "VODKA.EXE", "../vodka.exe", "other.exe" })
            {
                changed.Add(unexpected, new byte[] { 1 });
                Reject(() => UpdateInputs.Check(original, changed), "substituted " + unexpected);
                changed.Remove(unexpected);
            }
            Console.WriteLine("Passed isolated ZIP and support file checks.");
        }
    }
}
