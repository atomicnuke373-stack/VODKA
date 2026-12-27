// SPDX-License-Identifier: GPL-3.0-or-later
using System;
using System.Diagnostics;
using System.IO;
using System.Linq;

namespace VodkaPatch
{
    internal static class Tests
    {
        private static int count;
        private static void Verify(bool ok, string what)
        {
            if (!ok) throw new Exception("Failed " + what);
            ++count;
        }

        private static void Fails(Action action, string what)
        {
            try { action(); }
            catch (IOException) { ++count; return; }
            catch (InvalidDataException) { ++count; return; }
            throw new Exception("Should have rejected " + what);
        }

        [STAThread]
        private static void Main(string[] args)
        {
            System.Windows.Forms.Application.EnableVisualStyles();
            System.Windows.Forms.Application.SetCompatibleTextRenderingDefault(false);
            if (args.Length != 2) throw new ArgumentException("Expected the 0.9.2 and 0.9.3 input folders.");
            string dir = Path.Combine(Path.GetTempPath(), "VODKA-fixture-" + Guid.NewGuid().ToString("N"));
            if (Directory.Exists(dir)) throw new IOException();
            Directory.CreateDirectory(dir);
            var pair = Pair.Open();
            var engine = new Engine(dir, pair);
            string runtime = Path.Combine(dir, pair.Members[0].Name);
            string launcher = Path.Combine(dir, pair.Members[1].Name);
            string saved = Path.Combine(dir, Engine.Backup, pair.Members[0].Name + ".original");
            var marker = new[] {"launcher-config.json", "bindings.ini", "save.dat", "cache.bin", "mods.txt", "Uninstall.exe"};
            Action check = () => Verify(marker.All(k => File.ReadAllText(Path.Combine(dir, k)) == "preserve " + k)
                && !Directory.EnumerateFiles(dir, "*.tmp", SearchOption.AllDirectories).Any(), "unrelated files and cleanup");
            Action<int> ignore = n => {};
            Action update = () => engine.Run(State.Original, true, ignore);
            Action undo = () => engine.Run(State.Updated, false, ignore);
            try
            {
                foreach (var k in marker) File.WriteAllText(Path.Combine(dir, k), "preserve " + k);
                Fails(() => engine.Inspect(), "missing pair");
                foreach (var k in pair.Members) File.Copy(Path.Combine(args[0], k.Name), Path.Combine(dir, k.Name));
                Verify(engine.Inspect() == State.Original, "source");
                using (var taken = File.Open(Path.Combine(dir, ".vodka-install.lock"), FileMode.OpenOrCreate, FileAccess.ReadWrite, FileShare.None))
                    Fails(update, "busy installation");
                using (var taken = File.Open(launcher, FileMode.Open, FileAccess.Read, FileShare.None))
                    Fails(update, "open launcher");
                var stock = File.ReadAllBytes(runtime);
                var broken = (byte[])stock.Clone();
                broken[broken.Length - 1] ^= 1;
                File.WriteAllBytes(runtime, broken);
                Fails(update, "wrong version with same size");
                Window.Probe(dir, null, Verify, false);
                Verify(File.ReadAllBytes(runtime).SequenceEqual(broken), "unknown file retained");
                File.WriteAllBytes(runtime, stock);
                var elapsed = Stopwatch.StartNew();
                update();
                Console.WriteLine("Update applied and verified in {0:F2} s", elapsed.Elapsed.TotalSeconds);
                Verify(engine.Inspect() == State.Updated, "target");
                Window.Probe(dir, State.Updated, Verify, false);
                foreach (var item in pair.Members)
                {
                    Verify(File.ReadAllBytes(Path.Combine(dir, item.Name)).SequenceEqual(
                        File.ReadAllBytes(Path.Combine(args[1], item.Name))), "exact target bytes");
                    Verify(File.ReadAllBytes(Path.Combine(dir, Engine.Backup, item.Name + ".original")).SequenceEqual(
                        File.ReadAllBytes(Path.Combine(args[0], item.Name))), "exact rollback bytes");
                }
                Verify(FileVersionInfo.GetVersionInfo(launcher).ProductVersion == "0.9.3", "version");
                check();
                Fails(update, "stale update confirmation");
                File.WriteAllBytes(saved, broken);
                Fails(undo, "bad backup");
                Verify(engine.Inspect() == State.Updated, "no downgrade with corrupt backup");
                File.WriteAllBytes(saved, stock);
                undo();
                Verify(engine.Inspect() == State.Original, "restored source");
                Window.Probe(dir, State.Original, Verify, true);
                Verify(engine.Inspect() == State.Updated, "UI installed both files");
                undo();
                check();
                foreach (int step in new[] { 35, 75, 90 })
                {
                    Fails(() => engine.Run(State.Original, true, n => {
                        if (n == step) throw new IOException("Injected interruption");
                    }), "interrupted update");
                    Verify(engine.Inspect() == State.Original, "automatic recovery");
                    check();
                }
                File.WriteAllBytes(runtime, File.ReadAllBytes(Path.Combine(args[1], "vodka.exe")));
                Verify(engine.Inspect() == State.Incomplete, "interrupted pair detected");
                Window.Probe(dir, State.Incomplete, Verify, false);
                engine.Run(State.Incomplete, true, ignore);
                Verify(engine.Inspect() == State.Updated, "resume");
                Fails(() => engine.Run(State.Updated, false, n => {
                    if (n == 75) throw new IOException("Injected rollback interruption");
                }), "interrupted restore");
                Verify(engine.Inspect() == State.Updated, "restore is reversible");
                undo();
                Verify(engine.Inspect() == State.Original, "restored again");
                check();
                // Simulate a failed ReplaceFile after moving the old destination.
                string displaced = Path.Combine(dir, Engine.Backup, "injected.displaced");
                engine.BeforeReplace = path =>
                {
                    engine.BeforeReplace = null;
                    File.Move(path, displaced);
                    throw new IOException("Injected missing destination");
                };
                Fails(update, "interrupted ReplaceFile");
                Verify(engine.Inspect() == State.Recovery, "verified recovery marker");
                Window.Probe(dir, State.Recovery, Verify, false);
                string receipt = Path.Combine(dir, Engine.Backup, "vodka.exe.pending");
                string content = File.ReadAllText(receipt);
                File.WriteAllText(receipt, content + "x");
                Fails(() => engine.Inspect(), "invalid recovery record");
                File.WriteAllText(receipt, content);
                Fails(() => engine.Run(State.Recovery, true, ignore), "recovery cannot install");
                engine.Run(State.Recovery, false, ignore);
                Verify(engine.Inspect() == State.Original && File.ReadAllBytes(displaced).SequenceEqual(stock),
                    "restored missing file and kept displaced copy");
                File.Delete(displaced);
                var kept = Directory.GetFiles(dir, ".vodka-*.tmp");
                Verify(kept.Length == 2, "retain undo copies while interrupted");
                foreach (var p in kept) File.Delete(p);
                // A non-cooperating writer changes the file in the final exchange gap.
                engine.BeforeReplace = path =>
                {
                    engine.BeforeReplace = null;
                    File.WriteAllBytes(path, broken);
                };
                Fails(update, "intervening writer");
                var actual = Directory.GetFiles(Path.Combine(dir, Engine.Backup), "*.displaced").Single();
                Verify(File.ReadAllBytes(actual).SequenceEqual(broken), "preserve actual displaced contents");
                File.Delete(actual);
                Verify(engine.Inspect() == State.Original, "restored verified pair after race");
                check();
                Console.WriteLine("Passed {0} isolated checks", count);
            }
            finally
            {
                // Only our own fixture. Unknown files intentionally prevent directory removal.
                foreach (var name in marker.Concat(new[] { "vodka.exe", "vodka-launcher.exe", ".vodka-install.lock" }))
                    File.Delete(Path.Combine(dir, name));
                var originals = Path.Combine(dir, Engine.Backup);
                if (Directory.Exists(originals))
                {
                    foreach (var item in pair.Members) File.Delete(Path.Combine(originals, item.Name + ".original"));
                    Directory.Delete(originals, false);
                }
                Directory.Delete(dir, false);
            }
        }
    }
}
