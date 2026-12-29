// SPDX-License-Identifier: GPL-3.0-or-later
using System;
using System.IO;
using System.Reflection;
using System.Runtime.InteropServices;

[assembly: AssemblyTitle("VODKA 0.9.4 Update")]
[assembly: AssemblyProduct("VODKA")]
[assembly: AssemblyDescription("Update an existing 0.9.3 installation or restore its original files.")]
[assembly: AssemblyVersion("0.9.4.0")]
[assembly: AssemblyFileVersion("0.9.4.0")]
[assembly: AssemblyInformationalVersion("0.9.4")]
[assembly: DefaultDllImportSearchPaths(DllImportSearchPath.System32)]

namespace VodkaPatch
{
    // NSIS owns all UI. A probe never writes, and a later action is bound to
    // the exact state the user confirmed. Engine.Run rechecks under the lock.
    internal static class Helper
    {
        internal static int Run(string[] args)
        {
            if (args.Length != 2 || !Path.IsPathRooted(args[1])) return 20;
            try
            {
                var engine = new Engine(args[1], Pair.Open());
                var observed = engine.Inspect();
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
