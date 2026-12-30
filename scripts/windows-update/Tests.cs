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

        private static int Wizard(string setup, string dir, string action, string allowed)
        {
            var start = new ProcessStartInfo(setup, "/S /D=" + dir) {
                UseShellExecute = false, CreateNoWindow = true, WindowStyle = ProcessWindowStyle.Hidden
            };
            start.EnvironmentVariables["VODKA_WIZARD_FIXTURE"] = allowed;
            start.EnvironmentVariables["VODKA_WIZARD_TEST_ACTION"] = action;
            using (var process = Process.Start(start))
            {
                if (!process.WaitForExit(60000)) throw new IOException("Silent fixture timed out.");
                return process.ExitCode;
            }
        }

        private static void Main(string[] args)
        {
            if (args.Length != 3 && (args.Length != 4 || args[3] != "--early"))
                throw new ArgumentException("Expected original, target and compiled wizard, optionally --early.");
            bool early = args.Length == 4;
            string dir = Path.Combine(Path.GetTempPath(), "VODKA fixture Ω-" + Guid.NewGuid().ToString("N"));
            if (Directory.Exists(dir)) throw new IOException();
            Directory.CreateDirectory(dir);
            var pair = Pair.Open(early);
            var engine = new Engine(dir, pair);
            string runtime = Path.Combine(dir, pair.Members[0].Name);
            string launcher = Path.Combine(dir, pair.Members[1].Name);
            string saved = Path.Combine(dir, Engine.Backup, pair.Members[0].Name + ".original");
            string earlier = Path.Combine(dir, "VODKA rollback 0.9.2");
            string earlierFile = Path.Combine(earlier, "vodka.exe.original");
            var marker = new[] {".vodka-wizard-fixture", "launcher-config.json", "bindings.ini", "save.dat", "cache.bin", "mods.txt", "Uninstall.exe"};
            Action check = () => Verify(marker.All(k => File.ReadAllText(Path.Combine(dir, k)) == "preserve " + k)
                && File.ReadAllText(earlierFile) == "previous backup"
                && !Directory.EnumerateFiles(dir, "*.tmp", SearchOption.AllDirectories).Any(), "unrelated files and cleanup");
            Action<int> ignore = n => {};
            Action update = () => engine.Run(State.Original, true, ignore);
            Action undo = () => engine.Run(State.Updated, false, ignore);
            Func<string, int> probe = op => Helper.Run(new[] { op, dir });
            Func<string, int> wizard = op => Wizard(args[2], dir, op, dir);
            try
            {
                Verify(probe("--inspect") == 10, "probe missing");
                Verify(Helper.Run(new[] { "--update", "." }) == 20, "relative path rejected");
                Verify(Wizard(args[2], dir, "--update", dir) == 20, "unmarked directory rejected");
                foreach (var k in marker) File.WriteAllText(Path.Combine(dir, k), "preserve " + k);
                Verify(Engine.Backup == "VODKA rollback 0.9.3", "separate recovery folder");
                Directory.CreateDirectory(earlier);
                File.WriteAllText(earlierFile, "previous backup");
                Fails(() => engine.Inspect(), "missing pair");
                // A fresh install or an in-app upgrade has no wizard recovery pair.
                foreach (var k in pair.Members) File.Copy(Path.Combine(args[1], k.Name), Path.Combine(dir, k.Name));
                Verify(engine.Inspect() == State.Updated, "fresh target");
                Verify(probe("--inspect") == 34 && probe("--restore") == 34, "no restore without backups");
                Verify(wizard("--restore") != 0, "wizard refuses without backups");
                Verify(engine.Inspect() == State.Updated && !Directory.Exists(Path.Combine(dir, Engine.Backup))
                    && !File.Exists(Path.Combine(dir, ".vodka-install.lock")), "read-only backup probe");
                check();
                foreach (var k in pair.Members) File.Delete(Path.Combine(dir, k.Name));
                foreach (var k in pair.Members) File.Copy(Path.Combine(args[0], k.Name), Path.Combine(dir, k.Name));
                Verify(engine.Inspect() == State.Original, "source");
                Verify(probe("--inspect") == 30, "identify this 0.9.3 edition");
                var other = Pair.Open(!early);
                var wrong = new Engine(dir, other);
                Fails(() => wrong.Inspect(), "wrong edition must fail with matching version text");
                for (int i = 0; i < pair.Members.Length; ++i)
                {
                    int index = i;
                    var source = File.ReadAllBytes(Path.Combine(dir, pair.Members[index].Name));
                    Fails(() => other.Members[index].Upgrade(source), "reject a mixed pair");
                    byte[] output = pair.Members[index].Upgrade(source);
                    Verify(output.SequenceEqual(File.ReadAllBytes(Path.Combine(args[1], pair.Members[index].Name))),
                        "reconstructed target for this edition");
                    Verify(Delta.Hash(source) == pair.Members[index].OldHash, "input stays unchanged");
                }
                using (var taken = File.Open(Path.Combine(dir, ".vodka-install.lock"), FileMode.OpenOrCreate, FileAccess.ReadWrite, FileShare.None))
                    Fails(update, "busy installation");
                using (var taken = File.Open(launcher, FileMode.Open, FileAccess.Read, FileShare.None))
                    Fails(update, "open launcher");
                var stock = File.ReadAllBytes(runtime);
                // No original may be written if a different member already
                // changed and its backup is absent or belongs to another pair.
                string savedLauncher = Path.Combine(dir, Engine.Backup, "vodka-launcher.exe.original");
                var oldLauncher = File.ReadAllBytes(launcher);
                File.WriteAllBytes(launcher, File.ReadAllBytes(Path.Combine(args[1], "vodka-launcher.exe")));
                Verify(probe("--resume") == 10 && !File.Exists(saved), "missing other backup stops resume");
                Directory.CreateDirectory(Path.Combine(dir, Engine.Backup));
                var invalid = (byte[])oldLauncher.Clone();
                invalid[invalid.Length - 1] ^= 1;
                File.WriteAllBytes(savedLauncher, invalid);
                Verify(probe("--resume") == 10 && !File.Exists(saved), "wrong other backup stops resume");
                Verify(File.ReadAllBytes(savedLauncher).SequenceEqual(invalid), "preserve mismatched backup");
                File.WriteAllBytes(launcher, oldLauncher);
                Verify(probe("--update") == 10 && !File.Exists(saved), "reject mixed backup before update");
                File.Delete(savedLauncher);
                string stale = Path.Combine(dir, Engine.Backup, "vodka-launcher.exe.pending");
                File.WriteAllText(stale, "different source pair");
                Verify(probe("--update") == 10 && !File.Exists(saved), "stale receipt with existing file");
                File.Delete(stale);
                var broken = (byte[])stock.Clone();
                broken[broken.Length - 1] ^= 1;
                File.WriteAllBytes(runtime, broken);
                Fails(update, "wrong version with same size");
                Verify(probe("--inspect") == 10, "unsupported pair");
                Verify(wizard("--update") != 0, "wizard rejects unknown files");
                Verify(File.ReadAllBytes(runtime).SequenceEqual(broken), "unknown file retained");
                File.WriteAllBytes(runtime, stock);
                var elapsed = Stopwatch.StartNew();
                update();
                Console.WriteLine("Update applied and verified in {0:F2} s", elapsed.Elapsed.TotalSeconds);
                Verify(engine.Inspect() == State.Updated, "target");
                Verify(probe("--inspect") == 31, "probe target");
                Verify(probe("--update") == 21, "no double update");
                Verify(probe("--recover") == 21, "no unexpected restore");
                Verify(wizard("--update") != 0, "wizard cannot silently downgrade");
                Verify(engine.Inspect() == State.Updated, "same-version wizard leaves target intact");
                foreach (var item in pair.Members)
                {
                    Verify(File.ReadAllBytes(Path.Combine(dir, item.Name)).SequenceEqual(
                        File.ReadAllBytes(Path.Combine(args[1], item.Name))), "exact target bytes");
                    Verify(File.ReadAllBytes(Path.Combine(dir, Engine.Backup, item.Name + ".original")).SequenceEqual(
                        File.ReadAllBytes(Path.Combine(args[0], item.Name))), "exact rollback bytes");
                }
                Verify(FileVersionInfo.GetVersionInfo(launcher).ProductVersion == "0.9.4", "version");
                check();
                Fails(update, "stale update confirmation");
                File.WriteAllBytes(saved, broken);
                Verify(probe("--inspect") == 34 && probe("--restore") == 34, "no restore of bad backup");
                Fails(undo, "bad backup");
                Verify(engine.Inspect() == State.Updated, "no downgrade with corrupt backup");
                File.WriteAllBytes(saved, stock);
                Verify(probe("--inspect") == 31, "offer restore after backup repair");
                undo();
                Verify(engine.Inspect() == State.Original, "restored source");
                Verify(probe("--inspect") == 30, "probe stock");
                Verify(probe("--restore") == 21, "restore rejected on stock");
                Verify(probe("--resume") == 21, "resume rejected on stock");
                Verify(probe("--other") == 20, "unknown action rejected");
                Verify(Wizard(args[2], dir, "--update", dir + "other") == 20, "silent path mismatch");
                Verify(wizard("--other") == 20, "wizard rejects unknown action");
                Verify(engine.Inspect() == State.Original, "no write on rejection");
                Verify(wizard("--update") == 0, "wizard installed");
                foreach (var item in pair.Members)
                    Verify(File.ReadAllBytes(Path.Combine(dir, item.Name)).SequenceEqual(
                        File.ReadAllBytes(Path.Combine(args[1], item.Name))), "wizard exact target files");
                Verify(engine.Inspect() == State.Updated, "UI installed both files");
                Verify(wizard("--restore") == 0 && engine.Inspect() == State.Original, "wizard restored");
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
                Verify(probe("--inspect") == 32, "probe interrupted pair");
                Verify(probe("--update") == 21, "require resume");
                Verify(wizard("--resume") == 0, "wizard resumed");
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
                Verify(probe("--inspect") == 33, "probe recovery");
                Verify(probe("--update") == 21, "require recovery");
                string receipt = Path.Combine(dir, Engine.Backup, "vodka.exe.pending");
                string content = File.ReadAllText(receipt);
                File.WriteAllText(receipt, content + "x");
                Fails(() => engine.Inspect(), "invalid recovery record");
                File.WriteAllText(receipt, content);
                Fails(() => engine.Run(State.Recovery, true, ignore), "recovery cannot install");
                Verify(wizard("--recover") == 0, "wizard recovered missing file");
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
                File.Delete(earlierFile);
                if (Directory.Exists(earlier)) Directory.Delete(earlier, false);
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
