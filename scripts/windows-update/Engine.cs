// SPDX-License-Identifier: GPL-3.0-or-later
using System;
using System.IO;
using System.Linq;
using System.Diagnostics;
using System.Collections.Generic;
#if UNIVERSAL
using System.Runtime.InteropServices;
using Microsoft.Win32.SafeHandles;
#endif

namespace VodkaPatch
{
    internal enum State { Original, Updated, Incomplete, Recovery }

    internal sealed class Engine
    {
#if UNIVERSAL
        internal const string Backup = "VODKA rollback before 0.9.6";
        private const string Expected = "VODKA 0.9.2, 0.9.3, 0.9.4 or 0.9.5";
#else
        internal const string Backup = "VODKA rollback 0.9.3";
        private const string Expected = "VODKA 0.9.3";
#endif
        private readonly string root;
        private readonly Pair pair;
        private readonly string backup;
        private readonly string lease;
        private string Target(Member item) { return Path.Combine(root, item.Name); }
        private string Copy(Member item) { return Path.Combine(backup, item.Name + ".original"); }

        internal Engine(string folder, Pair files)
        {
            root = Path.GetFullPath(folder).TrimEnd(Path.DirectorySeparatorChar);
            if (!Path.IsPathRooted(root) || root.Length < 4 || root.StartsWith(@"\\", StringComparison.Ordinal))
                throw new InvalidDataException("Select the local VODKA install folder.");
            pair = files;
            backup = Path.Combine(root, Backup);
            lease = Path.Combine(root, ".vodka-install.lock");
        }

        internal static bool Present(string path, bool directory)
        {
            FileAttributes a;
            try { a = File.GetAttributes(path); }
            catch (FileNotFoundException) { return false; }
            catch (DirectoryNotFoundException) { return false; }
            if ((a & FileAttributes.ReparsePoint) != 0 || ((a & FileAttributes.Directory) != 0) != directory)
                throw new IOException("Unexpected file type or link at " + Path.GetFileName(path));
            return true;
        }

        private void CheckFolder()
        {
            for (var dir = new DirectoryInfo(root); dir != null; dir = dir.Parent)
                if (!Present(dir.FullName, true))
                    throw new DirectoryNotFoundException("Select an existing " + Expected + " folder.");
            Present(backup, true);
            Present(lease, false);
        }

        private static byte[] Read(string path, Member item)
        {
            if (!Present(path, false)) throw new FileNotFoundException("Missing " + Path.GetFileName(path));
            using (var f = new FileStream(path, FileMode.Open, FileAccess.Read, FileShare.Read))
            {
                if (f.Length != item.OldLength && f.Length != item.NewLength)
                    throw new InvalidDataException("Unexpected file size for " + item.Name + ". Keep the original " + Expected + " pair together.");
                using (var reader = new BinaryReader(f))
                {
                    byte[] bytes = reader.ReadBytes(checked((int)f.Length));
                    if (bytes.Length != f.Length) throw new EndOfStreamException();
                    return bytes;
                }
            }
        }

        private static bool Updated(Member item, byte[] bytes)
        {
            string digest = Delta.Hash(bytes);
            if (digest == item.OldHash && bytes.Length == item.OldLength) return false;
            if (digest == item.NewHash && bytes.Length == item.NewLength) return true;
            throw new InvalidDataException(item.Name + " does not match the supported version. No unknown file will be replaced.");
        }

        private byte[] ReadOld(Member item)
        {
            byte[] bytes = Read(Copy(item), item);
            if (Updated(item, bytes)) throw new InvalidDataException("Invalid rollback copy of " + item.Name);
            return bytes;
        }

        // A fresh installation can have the current pair and no wizard backup.
        // This probe is read-only. Run still verifies the copies under the lock.
        internal bool HasVerifiedRollback()
        {
            try
            {
                CheckFolder();
#if UNIVERSAL
                if (!SourceRecorded()) return false;
#endif
                foreach (var item in pair.Members) ReadOld(item);
                return true;
            }
            catch (FileNotFoundException) { return false; }
            catch (DirectoryNotFoundException) { return false; }
            catch (InvalidDataException) { return false; }
        }

        // The marker is a receipt only. It cannot supply paths or executable bytes.
        private string Marker(Member item) { return Path.Combine(backup, item.Name + ".pending"); }
        private byte[] Receipt(Member item)
        {
            return System.Text.Encoding.ASCII.GetBytes(
                pair.BuildId + " " + item.Name + " " + item.OldHash + " " + item.NewHash);
        }

        private bool Pending(Member item)
        {
            string marker = Marker(item);
            if (!Present(marker, false)) return false;
            byte[] receipt = Receipt(item);
            if (new FileInfo(marker).Length != receipt.Length || !File.ReadAllBytes(marker).SequenceEqual(receipt))
                throw new InvalidDataException("A recovery record is damaged. Keep the rollback folder.");
            return true;
        }

        private void Begin(Member item)
        {
            if (Pending(item)) return;
            string temp = WriteNew(backup, Receipt(item));
            try { File.Move(temp, Marker(item)); }
            finally { Cleanup(temp); }
        }

        private void End(Member item)
        {
            if (Pending(item)) Cleanup(Marker(item));
        }

#if UNIVERSAL
        internal void CheckInstallation(bool install)
        {
            CheckFolder();
            CheckProcesses();
            // A damaged or customized shader pack must never prevent restoring
            // a verified earlier pair, including after an interruption.
            if (install) Pair.CheckShaders(root);
        }

        // Tie the whole rollback pair to this exact wizard and source, even
        // after the temporary per-file recovery records have been removed.
        private bool SourceRecorded(bool create = false)
        {
            string path = Path.Combine(backup, "source.txt");
            byte[] receipt = pair.Members.SelectMany(Receipt).ToArray();
            if (!Present(path, false))
            {
                if (!create) return false;
                string temp = WriteNew(backup, receipt);
                try { File.Move(temp, path); }
                finally { Cleanup(temp); }
            }
            if (new FileInfo(path).Length != receipt.Length || !File.ReadAllBytes(path).SequenceEqual(receipt))
                throw new InvalidDataException("This rollback belongs to another update.");
            return true;
        }
#endif
        internal State Inspect()
        {
            CheckFolder();
#if UNIVERSAL
            bool recorded = SourceRecorded();
            int receipts = 0;
#endif
            int missing = 0;
            var changed = new List<Member>();
            foreach (var item in pair.Members)
            {
                bool pending = Pending(item);
#if UNIVERSAL
                if (pending) ++receipts;
#endif
                if (!Present(Target(item), false) && pending) { ++missing; continue; }
                if (Updated(item, Read(Target(item), item))) changed.Add(item);
            }
#if UNIVERSAL
            // A manually mixed pair is never an update candidate. Repair is
            // possible only for a transaction with BOTH verified originals.
            if (missing != 0 || (changed.Count != 0 && changed.Count != pair.Members.Length))
            {
                if (!recorded || receipts != pair.Members.Length || missing > 1)
                    throw new InvalidDataException("No verified interrupted update.");
                foreach (var item in pair.Members) ReadOld(item);
                return missing == 0 ? State.Incomplete : State.Recovery;
            }
#else
            if (missing != 0)
            {
                if (missing != 1) throw new InvalidDataException("A verified existing VODKA file is required.");
                foreach (var item in pair.Members) ReadOld(item);
                return State.Recovery;
            }
#endif
            if (changed.Count == pair.Members.Length) return State.Updated;
            // Refuse a partial or cross-edition rollback before saving even
            // one new original. Run repeats this check under the file lock.
            foreach (var item in pair.Members)
            {
                if (changed.Contains(item) || Present(Copy(item), false)) ReadOld(item);
            }
            return changed.Count == 0 ? State.Original : State.Incomplete;
        }

        private void RepairMissing()
        {
            // Only after an explicit restore request, under the installation lease.
            foreach (var item in pair.Members)
            {
                if (Present(Target(item), false)) continue;
                if (!Pending(item)) throw new IOException("No verified interrupted replacement.");
                string tmp = WriteNew(root, ReadOld(item));
                try
                {
                    CheckProcesses();
                    File.Move(tmp, Target(item));
                    if (Updated(item, Read(Target(item), item))) throw new IOException("Restore verification failed.");
#if !UNIVERSAL
                    End(item);
#endif
                }
                finally { Cleanup(tmp); }
            }
        }
#if UNIVERSAL
        // FILE_ID_INFO covers directory aliases and executable hard links.
        // Use the same checks for side-by-side installations and test fixtures.
        [StructLayout(LayoutKind.Sequential)]
        private struct FileId
        {
            public ulong Volume, Low, High;
            internal bool Same(FileId other)
            {
                return Volume == other.Volume && Low == other.Low && High == other.High;
            }
        }

        [DllImport("kernel32.dll", ExactSpelling = true, CharSet = CharSet.Unicode, SetLastError = true)]
        private static extern SafeFileHandle CreateFileW(string path, uint access, FileShare share,
            IntPtr security, FileMode mode, uint flags, IntPtr template);

        [DllImport("kernel32.dll", ExactSpelling = true, SetLastError = true)]
        private static extern bool GetFileInformationByHandleEx(SafeFileHandle handle, int infoClass,
            out FileId id, uint size);

        private static FileId Identify(string path)
        {
            const uint BackupSemantics = 0x02000000; // Also open directory handles.
            const int FileIdInfo = 18;
            using (var h = CreateFileW(path, 0, FileShare.ReadWrite | FileShare.Delete,
                IntPtr.Zero, FileMode.Open, BackupSemantics, IntPtr.Zero))
            {
                FileId id;
                if (h.IsInvalid || !GetFileInformationByHandleEx(h, FileIdInfo, out id, (uint)Marshal.SizeOf(typeof(FileId))) ||
                    id.Volume == 0 || (id.Low | id.High) == 0)
                    throw new IOException("Could not verify a Windows file identity.");
                return id;
            }
        }

        internal bool UsesInstallation(string executable)
        {
            if (String.IsNullOrEmpty(executable) || !Path.IsPathRooted(executable) ||
                Identify(root).Same(Identify(Path.GetDirectoryName(executable)))) return true;
            var image = Identify(executable);
            foreach (var member in pair.Members)
            {
                string path = Target(member);
                if (Present(path, false) && image.Same(Identify(path))) return true;
            }
            return false;
        }

        private void CheckProcesses()
        {
            foreach (string name in new[] { "vodka", "vodka-launcher" })
            {
                var open = Process.GetProcessesByName(name);
                try
                {
                    foreach (var process in open)
                        if (UsesInstallation(process.MainModule.FileName))
                            throw new IOException("Close VODKA and its launcher first.");
                }
                catch (System.ComponentModel.Win32Exception e) { throw new IOException("Cannot verify an active process.", e); }
                catch (InvalidOperationException e) { throw new IOException("Cannot verify an active process.", e); }
                finally { foreach (var process in open) process.Dispose(); }
            }
        }
#else
        // Never stop the game, the launcher or another instance of the updater.
        private static void CheckProcesses()
        {
            foreach (string name in new[] { "vodka", "vodka-launcher" })
            {
                var open = Process.GetProcessesByName(name);
                foreach (var p in open) p.Dispose();
                if (open.Length != 0)
                    throw new IOException("Close VODKA and its launcher, then run this update again.");
            }
        }
#endif

        private static string WriteNew(string directory, byte[] bytes)
        {
            string path = Path.Combine(directory, ".vodka-" + Guid.NewGuid().ToString("N") + ".tmp");
            bool mine = false;
            try
            {
                using (var file = new FileStream(path, FileMode.CreateNew, FileAccess.Write, FileShare.None))
                {
                    mine = true;
                    file.Write(bytes, 0, bytes.Length);
                    file.Flush(true);
                }
                return path;
            }
            catch
            {
                if (mine) Cleanup(path);
                throw;
            }
        }

        private static void Cleanup(string path)
        {
            try { if (path != null && Present(path, false)) File.Delete(path); }
            catch (IOException) { }
            catch (UnauthorizedAccessException) { }
        }

        private void KeepOriginal(Member item, byte[] bytes)
        {
            if (!Present(Copy(item), false))
            {
                string temp = WriteNew(backup, bytes);
                try { File.Move(temp, Copy(item)); }
                finally { Cleanup(temp); }
            }
            ReadOld(item);
        }

        private sealed class Change
        {
            public Member Item;
            public byte[] Before;
            public string Stage, Undo;
            public bool WasNew;
        }

        private void Prepare(Change entry, bool install)
        {
            var item = entry.Item;
            byte[] original = install ? entry.Before : ReadOld(item);
            byte[] replacement = install ? item.Upgrade(original) : original;
            if (install) KeepOriginal(item, original);
            entry.Stage = WriteNew(root, replacement);
            entry.Undo = WriteNew(root, entry.Before);
            if (Updated(item, Read(entry.Stage, item)) != install ||
                Updated(item, Read(entry.Undo, item)) != entry.WasNew)
                throw new IOException("A staged file failed verification.");
        }

#if PATCH_TEST
        internal Action<string> BeforeReplace;
#endif
        private void Exchange(Change entry, bool reverse)
        {
            var item = entry.Item;
            var path = Target(item);
            var temp = reverse ? entry.Undo : entry.Stage;
            bool wasNew = reverse ? !entry.WasNew : entry.WasNew;
            CheckFolder();
            CheckProcesses();
            if (Updated(item, Read(temp, item)) == wasNew || Updated(item, Read(path, item)) != wasNew)
                throw new IOException("A VODKA file changed while the update was running.");
            Begin(item);
            // Keep the file actually displaced by Windows until both sides are verified.
            // This also covers a second writer racing the final preflight read.
            var displaced = Path.Combine(backup, item.Name + "." + Guid.NewGuid().ToString("N") + ".displaced");
#if PATCH_TEST
            if (BeforeReplace != null) BeforeReplace(path);
#endif
            File.Replace(temp, path, displaced);
            try
            {
                if (Updated(item, Read(displaced, item)) != wasNew || Updated(item, Read(path, item)) == wasNew)
                    throw new IOException("Unexpected file identity.");
            }
            catch (Exception ex)
            {
                throw new IOException("Another writer may have changed VODKA. The displaced copy is in " +
                    Backup + " under " + Path.GetFileName(displaced) + ".", ex);
            }
            Cleanup(displaced);
#if !UNIVERSAL
            End(item);
#endif
        }
        internal void Run(State expected, bool install, Action<int> progress)
        {
            CheckFolder();
            CheckProcesses();
            using (var gate = new FileStream(lease, FileMode.OpenOrCreate, FileAccess.ReadWrite, FileShare.None))
            {
                gate.Lock(0, 1);
#if UNIVERSAL
                CheckInstallation(install);
                if (install ? expected != State.Original : !HasVerifiedRollback())
                    throw new InvalidDataException("No matching source or rollback pair.");
#endif
                if (Inspect() != expected)
                    throw new IOException("The installed version has changed. Reopen the updater.");
                if (expected == State.Recovery)
                {
                    if (install) throw new IOException("Restore the original pair before continuing.");
                    RepairMissing();
                    expected = Inspect();
                }
                bool resolved = false;
                var plan = new List<Change>();
                var done = new Stack<Change>();
                try
                {
                    if (install && !Present(backup, true))
                    {
                        Directory.CreateDirectory(backup);
                        CheckFolder();
                    }
                    foreach (var item in pair.Members)
                    {
                        byte[] before = Read(Target(item), item);
                        bool wasNew = Updated(item, before);
                        if (wasNew == install)
                        {
                            if (install) ReadOld(item);
                            continue;
                        }
                        var entry = new Change { Item = item, Before = before, WasNew = wasNew };
                        plan.Add(entry);
                        Prepare(entry, install);
                        progress(10 + 25 * plan.Count);
                    }
#if UNIVERSAL
                    // Keep both receipts until the pair is committed or both
                    // files are back. A power loss must not authorize a guess.
                    SourceRecorded(install);
                    if (!HasVerifiedRollback()) throw new IOException("Could not verify both original files.");
                    foreach (var item in pair.Members) Begin(item);
#endif
                    foreach (var entry in plan)
                    {
                        done.Push(entry);
                        Exchange(entry, false);
                        progress(60 + 15 * done.Count);
                    }
                    if (Inspect() != (install ? State.Updated : State.Original))
                        throw new IOException("The installed file pair failed verification.");
#if UNIVERSAL
                    CheckInstallation(install);
                    if (!HasVerifiedRollback()) throw new IOException("The rollback files changed.");
#endif
                    foreach (var item in pair.Members) End(item);
                    progress(100);
                    resolved = true;
                }
                catch (Exception cause)
                {
                    var failed = new List<string>();
                    while (done.Count != 0)
                    {
                        var entry = done.Pop();
                        try
                        {
#if UNIVERSAL
                            // ReplaceFile may move the destination and then
                            // fail. Only restore a still-missing target from
                            // this transaction's pre-verified undo copy.
                            if (!Present(Target(entry.Item), false))
                            {
                                CheckFolder();
                                CheckProcesses();
                                if (!Pending(entry.Item) || !SourceRecorded() ||
                                    Updated(entry.Item, Read(entry.Undo, entry.Item)) != entry.WasNew)
                                    throw new IOException("Unverified interrupted file.");
                                File.Move(entry.Undo, Target(entry.Item));
                            }
#endif
                            if (Updated(entry.Item, Read(Target(entry.Item), entry.Item)) != entry.WasNew)
                                Exchange(entry, true);
#if !UNIVERSAL
                            else End(entry.Item);
#endif
                        }
                        catch { failed.Add(entry.Item.Name); }
                    }
                    if (failed.Count != 0)
                        throw new IOException("Recovery is incomplete. Close VODKA and rerun the update. Keep the rollback folder. Check " +
                            String.Join(", ", failed.ToArray()) + ".", cause);
                    if (Inspect() != expected)
                        throw new IOException("VODKA changed unexpectedly. Keep the rollback folder and rerun the updater.", cause);
#if UNIVERSAL
                    if (expected == State.Original || expected == State.Updated)
                        foreach (var item in pair.Members) End(item);
#endif
                    resolved = true;
                    throw new IOException("Your previous files are still in place. " + cause.Message, cause);
                }
                finally
                {
                    foreach (var step in plan)
                    {
                        Cleanup(step.Stage);
                        if (resolved) Cleanup(step.Undo);
                    }
                }
            }
        }
    }
}
