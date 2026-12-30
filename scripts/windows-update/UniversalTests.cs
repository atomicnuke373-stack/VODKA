// SPDX-License-Identifier: GPL-3.0-or-later
// Real release files in disposable folders only. Never run either VODKA executable.
using System;
using System.Collections.Generic;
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

        private static void Reject(Action action, string what)
        {
            try { action(); }
            catch (IOException) { ++count; return; }
            catch (InvalidDataException) { ++count; return; }
            throw new Exception("Accepted " + what);
        }

        private static int Wizard(string setup, string dir, string action)
        {
            var start = new ProcessStartInfo(setup, "/S /D=" + dir) {
                UseShellExecute = false, CreateNoWindow = true, WindowStyle = ProcessWindowStyle.Hidden
            };
            start.EnvironmentVariables["VODKA_WIZARD_FIXTURE"] = dir;
            start.EnvironmentVariables["VODKA_WIZARD_TEST_ACTION"] = action;
            using (var process = Process.Start(start))
            {
                if (!process.WaitForExit(120000)) throw new IOException("Silent fixture timed out.");
                return process.ExitCode;
            }
        }

        private static void CheckPair(Pair pair, string root, bool target, string suffix = "")
        {
            foreach (var member in pair.Members)
            {
                string path = Path.Combine(root, member.Name + suffix);
                Verify(Delta.Hash(File.ReadAllBytes(path)) == (target ? member.NewHash : member.OldHash),
                    "exact " + member.Name + suffix);
            }
        }

        private static void Flip(string path)
        {
            using (var f = File.Open(path, FileMode.Open, FileAccess.ReadWrite, FileShare.None))
            {
                f.Position = f.Length - 1;
                int b = f.ReadByte();
                f.Position = f.Length - 1;
                f.WriteByte((byte)(b ^ 1));
            }
        }

        private static void Interruptions(string root, Pair pair, string target, string setup, int code)
        {
            var engine = new Engine(root, pair);
            var backup = Path.Combine(root, Engine.Backup);
            string runtime = Path.Combine(root, "vodka.exe");
            string launcher = Path.Combine(root, "vodka-launcher.exe");
            Action update = () => engine.Run(State.Original, true, n => {});
            Func<int> inspect = () => Helper.Run(new[] { "--inspect", root });
            using (var lease = File.Open(Path.Combine(root, ".vodka-install.lock"), FileMode.OpenOrCreate,
                FileAccess.ReadWrite, FileShare.None))
                Reject(update, "busy installation");
            using (var handle = File.Open(launcher, FileMode.Open, FileAccess.Read, FileShare.None))
                Reject(update, "busy launcher");
            foreach (int step in new[] { 35, 75, 90 })
            {
                Reject(() => engine.Run(State.Original, true, n => {
                    if (n == step) throw new IOException("Injected write failure");
                }), "failed update");
                CheckPair(pair, root, false);
                Verify(inspect() == code, "automatic rollback after update");
            }
            // The destination vanished between preflight and ReplaceFile.
            // Cancel the write and retain the verified journal to simulate
            // a later power loss without running any processes in the game.
            string moved = Path.Combine(backup, "injected.displaced");
            string[] pending = pair.Members.Select(m => Path.Combine(backup, m.Name + ".pending")).ToArray();
            byte[][] receipts = null;
            engine.BeforeReplace = path => {
                engine.BeforeReplace = null;
                receipts = pending.Select(File.ReadAllBytes).ToArray();
                File.Move(path, moved);
                throw new IOException("Injected missing destination");
            };
            Reject(update, "failed replacement after renaming the destination");
            CheckPair(pair, root, false);
            Verify(Delta.Hash(File.ReadAllBytes(moved)) == pair.Members[0].OldHash, "displaced file retained");
            File.Delete(moved);
            Verify(pending.All(p => !File.Exists(p)), "cleared recovered markers");

            File.Copy(Path.Combine(target, "vodka.exe"), runtime, true);
            Verify(inspect() == 10, "manual mix with backups but no live transaction");
            File.WriteAllBytes(pending[0], receipts[0]);
            Verify(inspect() == 10, "single receipt cannot authorize a mixed pair");
            File.WriteAllBytes(pending[1], receipts[1]);
            Verify(inspect() == code + 2, "interrupted pair detected");
            Verify(Helper.Run(new[] { "--update", root, (code + 2).ToString() }) == 21, "never install over a mix");
            Verify(Wizard(setup, root, "--recover") == 0, "wizard restores interrupted pair");
            CheckPair(pair, root, false);

            File.Delete(launcher);
            for (int i = 0; i < pending.Length; ++i) File.WriteAllBytes(pending[i], receipts[i]);
            Flip(pending[1]);
            Verify(inspect() == 10, "damaged recovery record");
            Flip(pending[1]);
            Verify(inspect() == code + 3, "verified missing destination");
            string marker = Path.Combine(root, "shader-replace", ".shader-pack-version");
            File.WriteAllText(marker, "preserve");
            try
            {
                Verify(Wizard(setup, root, "--recover") == 0 && File.ReadAllText(marker) == "preserve",
                    "recover missing destination with a foreign pack");
            }
            finally { File.Delete(marker); }
            CheckPair(pair, root, false);

            engine.BeforeReplace = path => { engine.BeforeReplace = null; Flip(path); };
            Reject(update, "intervening writer");
            string actual = Directory.GetFiles(backup, "*.displaced").Single();
            Flip(actual);
            Verify(Delta.Hash(File.ReadAllBytes(actual)) == pair.Members[0].OldHash, "preserve actual displaced bytes");
            File.Delete(actual);
            CheckPair(pair, root, false);
        }

        private static void Exercise(string[] sources, int index, string target, string setup)
        {
            var source = Source.All[index];
            var pair = Pair.Open(index);
            int code = 40 + 4 * index;
            string root = Path.Combine(Path.GetTempPath(), "VODKA fixture ÃŽÂ©-" + Guid.NewGuid().ToString("N"));
            if (Directory.Exists(root)) throw new IOException();
            Directory.CreateDirectory(root);
            string backup = Path.Combine(root, Engine.Backup);
            string launcher = Path.Combine(root, "vodka-launcher.exe");
            var preserved = new[] { ".vodka-wizard-fixture", "launcher-config.json", "bindings.ini", "save.dat",
                "mods.txt", "cache.bin", "Uninstall.exe", "shader-replace/notes.txt", "VODKA rollback 0.9.2/vodka.exe.original",
                "VODKA rollback 0.9.3/vodka-launcher.exe.original",
                "VODKA rollback before 0.9.5/source.txt" };
            var shaders = new List<string>();
            Func<int> inspect = () => Helper.Run(new[] { "--inspect", root });
            Func<string, int> wizard = op => Wizard(setup, root, op);
            try
            {
                CheckPair(pair, sources[index], false);
                CheckPair(pair, target, true);
                foreach (var item in pair.Members)
                    File.Copy(Path.Combine(sources[index], item.Name), Path.Combine(root, item.Name));
                Verify(FileVersionInfo.GetVersionInfo(launcher).ProductVersion == source.Version, "source version");
                // Copy only builder-staged support from the pinned ZIP.
                var shaderDir = Path.Combine(sources[2], "shader-replace");
                foreach (var file in Directory.EnumerateFiles(shaderDir, "*", SearchOption.AllDirectories))
                {
                    string path = Path.Combine(root, "shader-replace", file.Substring(shaderDir.Length + 1));
                    Directory.CreateDirectory(Path.GetDirectoryName(path));
                    File.Copy(file, path);
                    shaders.Add(path);
                }
                Verify(shaders.Count == 184, "support inventory");
                if (index == 0) Verify(wizard("--update") == 20, "unmarked fixture rejected");
                foreach (var name in preserved)
                {
                    string path = Path.Combine(root, name);
                    Directory.CreateDirectory(Path.GetDirectoryName(path));
                    File.WriteAllText(path, "preserve " + name);
                }
                Verify(inspect() == code, "bind exact source edition");
                if (index >= 3)
                {
                    var location = new Engine(root, pair);
                    Verify(location.UsesInstallation(launcher), "block same installation");
                    Verify(!location.UsesInstallation(Path.Combine(sources[index], "vodka-launcher.exe")),
                        "separate installation with identical bytes");
                    Reject(() => location.UsesInstallation(Path.Combine(root, "shader-replace", "absent.exe")),
                        "unverifiable process image");
                    foreach (string extra in new[] { "0123456789abcdef.compute.dxil", "0123456789ABCDEF.PIXEL.CBVS",
                        "nvidia-od/0123456789abcdef.mesh.views", ".shader-pack-version" })
                    {
                        string path = Path.Combine(root, "shader-replace", extra);
                        File.WriteAllText(path, "preserve");
                        try
                        {
                            Verify(inspect() == 10 && Helper.Run(new[] { "--update", root, code.ToString() }) == 10 &&
                                File.ReadAllText(path) == "preserve", "refuse added pack member " + extra);
                        }
                        finally { File.Delete(path); }
                    }
                }
                int[] mixed = { 3, 2, 1, 4, 3 };
                int other = mixed[index];
                Verify(Helper.Run(new[] { "--update", root, (40 + 4 * other).ToString() }) != 0, "stale edition");
                File.Copy(Path.Combine(sources[other], "vodka-launcher.exe"), launcher, true);
                Verify(inspect() == 10, "mixed pair, including same-version launchers");
                File.Copy(Path.Combine(sources[index], "vodka-launcher.exe"), launcher, true);
                Flip(launcher);
                Verify(inspect() == 10, "same-size launcher corruption");
                Flip(launcher);
                Flip(shaders[0]);
                Verify(inspect() == 10 && Helper.Run(new[] { "--update", root, code.ToString() }) == 10,
                    "corrupted support, including after confirmation");
                Flip(shaders[0]);
                Verify(!Directory.Exists(backup), "rejection before backup");
                if (index >= 3)
                {
                    foreach (var item in pair.Members)
                        File.Copy(Path.Combine(target, item.Name), Path.Combine(root, item.Name), true);
                    Verify(inspect() == 34 && wizard("--restore") != 0, "fresh target has no wizard rollback");
                    foreach (var item in pair.Members)
                        File.Copy(Path.Combine(sources[index], item.Name), Path.Combine(root, item.Name), true);
                }

                Verify(wizard("--update") == 0 && inspect() == code + 1, "update both programs");
                Verify(FileVersionInfo.GetVersionInfo(launcher).ProductVersion == "0.9.6", "target version");
                CheckPair(pair, root, true);
                CheckPair(pair, backup, false, ".original");
                if (index >= 3)
                {
                    Verify(wizard("--update") != 0, "no implicit downgrade");
                    string saved = Path.Combine(backup, "vodka.exe.original");
                    Flip(saved);
                    Verify(inspect() == 34 && wizard("--restore") != 0, "damaged rollback rejected");
                    Flip(saved);
                    string stamp = Path.Combine(backup, "source.txt");
                    Flip(stamp);
                    Verify(inspect() == 10, "damaged source receipt");
                    Flip(stamp);
                    var engine = new Engine(root, pair);
                    Reject(() => engine.Run(State.Updated, false, n => {
                        if (n == 75) throw new IOException("Injected restore failure");
                    }), "interrupted restore");
                    CheckPair(pair, root, true);
                }
                Flip(shaders[0]);
                Verify(wizard("--restore") == 0, "restore even with a damaged shader pack");
                Verify(inspect() == 10, "damaged shader still blocks a new install");
                Flip(shaders[0]);
                Verify(inspect() == code, "restore exact previous version");
                CheckPair(pair, root, false);
                if (index >= 3) Interruptions(root, pair, target, setup, code);
                CheckPair(pair, backup, false, ".original");
                Verify(preserved.All(k => File.ReadAllText(Path.Combine(root, k)) == "preserve " + k),
                    "rollback chain and user data unchanged");
                Verify(!Directory.EnumerateFiles(root, "*.tmp", SearchOption.AllDirectories).Any(), "no stray staging files");
                Console.WriteLine("Verified update and restore from {0}, source {1}.", source.Version, index);
            }
            finally
            {
                // Only known files under this private fixture. Unknown files
                // intentionally prevent directory removal.
                foreach (var path in shaders) File.Delete(path);
                foreach (var item in pair.Members) File.Delete(Path.Combine(root, item.Name));
                foreach (var name in preserved.Concat(new[] { ".vodka-install.lock" }))
                    if (File.Exists(Path.Combine(root, name))) File.Delete(Path.Combine(root, name));
                if (Directory.Exists(backup))
                {
                    foreach (var item in pair.Members) File.Delete(Path.Combine(backup, item.Name + ".original"));
                    File.Delete(Path.Combine(backup, "source.txt"));
                    Directory.Delete(backup, false);
                }
                foreach (var sub in new[] { "VODKA rollback before 0.9.5", "shader-replace/nvidia-od", "shader-replace",
                    "VODKA rollback 0.9.2", "VODKA rollback 0.9.3" })
                    if (Directory.Exists(Path.Combine(root, sub))) Directory.Delete(Path.Combine(root, sub), false);
                Directory.Delete(root, false);
            }
        }

        private static void Main(string[] args)
        {
            if (args.Length != 7) throw new ArgumentException("Expected original, target, wizard and four source folders.");
            var sources = new[] { args[3], args[4], args[0], args[5], args[6] };
            Verify(Source.All.Length == sources.Length, "all supported sources");
            for (int i = 0; i < sources.Length; ++i) Exercise(sources, i, args[1], args[2]);
            Console.WriteLine("Passed {0} isolated universal updater checks.", count);
        }
    }
}
