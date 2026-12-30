// SPDX-License-Identifier: GPL-3.0-or-later
using System;
using System.IO;
using System.Reflection;
using System.Runtime.InteropServices;

[assembly: AssemblyProduct("VODKA")]
#if UNIVERSAL
[assembly: AssemblyTitle("VODKA 0.9.6 Update")]
[assembly: AssemblyDescription("Update VODKA 0.9.2, 0.9.3, 0.9.4 or 0.9.5, or restore the original pair.")]
[assembly: AssemblyVersion("0.9.6.0")]
[assembly: AssemblyFileVersion("0.9.6.0")]
[assembly: AssemblyInformationalVersion("0.9.6")]
#else
[assembly: AssemblyTitle("VODKA 0.9.4 Update")]
[assembly: AssemblyDescription("Update an existing 0.9.3 installation or restore its original files.")]
[assembly: AssemblyVersion("0.9.4.0")]
[assembly: AssemblyFileVersion("0.9.4.0")]
[assembly: AssemblyInformationalVersion("0.9.4")]
#endif
[assembly: DefaultDllImportSearchPaths(DllImportSearchPath.System32)]

namespace VodkaPatch
{
    // NSIS owns all UI. A probe never writes, and a later action is bound to
    // the exact state the user confirmed. Engine.Run rechecks under the lock.
    internal static class Helper
    {
#if UNIVERSAL
        // Return 40 + 4 * edition + state. Never infer the edition from a
        // version string or from the launcher alone. A fresh 0.9.6 pair
        // without a verified wizard rollback is a read-only result (34).
        private static int Probe(string folder)
        {
            int rejected = 10;
            for (int i = 0; i < Source.All.Length; ++i)
            {
                var engine = new Engine(folder, Pair.Open(i));
                if (i == 0) engine.CheckInstallation(false);
                try
                {
                    State state = engine.Inspect();
                    if (state == State.Original) engine.CheckInstallation(true);
                    if (state == State.Updated && !engine.HasVerifiedRollback())
                    {
                        rejected = 34;
                        continue;
                    }
                    return 40 + 4 * i + (int)state;
                }
                catch (InvalidDataException) { }
            }
            return rejected;
        }
#else
        // Bind the whole transaction to one source pair. A partial update
        // must have a matching original for every file it already replaced.
        private static Engine Select(string folder, out State state)
        {
            foreach (bool early in new[] { false, true })
            {
                var engine = new Engine(folder, Pair.Open(early));
                try
                {
                    state = engine.Inspect();
                    if (state != State.Updated || engine.HasVerifiedRollback() || early)
                        return engine;
                }
                catch (InvalidDataException) { if (early) throw; }
            }
            throw new InvalidDataException("Keep the matching VODKA 0.9.3 files together.");
        }
#endif

        internal static int Run(string[] args)
        {
            try
            {
#if UNIVERSAL
                if (args.Length < 2 || !Path.IsPathRooted(args[1])) return 20;
                if (args.Length == 2 && args[0] == "--inspect") return Probe(args[1]);
                int code;
                if (args.Length != 3 || !Int32.TryParse(args[2], out code) ||
                    code < 40 || code >= 40 + 4 * Source.All.Length) return 20;
                var engine = new Engine(args[1], Pair.Open((code - 40) / 4));
                State observed = (State)((code - 40) % 4);
                bool install = args[0] == "--update";
                if (install ? observed != State.Original :
                    args[0] == "--restore" ? observed != State.Updated :
                    args[0] != "--recover" || (observed != State.Recovery && observed != State.Incomplete))
                    return 21;
                if (engine.Inspect() != observed) return 21;
                if (!install && !engine.HasVerifiedRollback()) return 34;
                engine.Run(observed, install, n => {});
#else
                if (args.Length != 2 || !Path.IsPathRooted(args[1])) return 20;
                State observed;
                var engine = Select(args[1], out observed);
                if (observed == State.Updated && (args[0] == "--inspect" || args[0] == "--restore") &&
                    !engine.HasVerifiedRollback()) return 34;
                switch (args[0])
                {
                    case "--inspect": return 30 + (int)observed;
                    case "--update": if (observed != State.Original) return 21; break;
                    case "--resume": if (observed != State.Incomplete) return 21; break;
                    case "--restore": if (observed != State.Updated) return 21; break;
                    case "--recover": if (observed != State.Recovery) return 21; break;
                    default: return 20;
                }
                engine.Run(observed, args[0] == "--update" || args[0] == "--resume", n => {});
#endif
                return 0;
            }
            catch (InvalidDataException) { return 10; }
            catch (FileNotFoundException) { return 10; }
            catch (DirectoryNotFoundException) { return 10; }
            catch (UnauthorizedAccessException) { return 11; }
            catch (IOException) { return 11; }
            catch (Exception) { return 12; }
        }

        private static int Main(string[] args) { return Run(args); }
    }
}
