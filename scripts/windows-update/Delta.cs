// SPDX-License-Identifier: GPL-3.0-or-later
using System;
using System.IO;
using System.ComponentModel;
using System.Security.Cryptography;
using System.Runtime.InteropServices;

namespace VodkaPatch
{
    // MSDelta from System32. The updater contains only the apply path.
    internal static class Delta
    {
#if !UNIVERSAL
        [StructLayout(LayoutKind.Sequential)]
        private struct Input
        {
            public IntPtr Address;
            public UIntPtr Size;
            public int Editable;
        }

        private sealed class Pin : IDisposable
        {
            private GCHandle handle;
            public Input Block;
            public Pin(byte[] bytes)
            {
                handle = GCHandle.Alloc(bytes, GCHandleType.Pinned);
                Block = new Input { Address = handle.AddrOfPinnedObject(), Size = (UIntPtr)bytes.Length };
            }
            public void Dispose() { if (handle.IsAllocated) handle.Free(); }
        }

#endif
        internal static string Hash(byte[] bytes)
        {
            using (var digest = SHA256.Create())
                return BitConverter.ToString(digest.ComputeHash(bytes)).Replace("-", "");
        }

#if !UNIVERSAL
        [DefaultDllImportSearchPaths(DllImportSearchPath.System32)]
        [DllImport("msdelta.dll", SetLastError=true, ExactSpelling=true)]
        private static extern bool ApplyDeltaProvidedB(long flags, Input source,
            Input patch, IntPtr output, UIntPtr length);

        internal static byte[] Apply(byte[] original, byte[] patch, int length)
        {
            if (length < 1 || length > 128 * 1024 * 1024)
                throw new InvalidDataException("Unexpected target length.");
            var result = new byte[length];
            using (var a = new Pin(original))
            using (var b = new Pin(patch))
            using (var c = new Pin(result))
                if (!ApplyDeltaProvidedB(0, a.Block, b.Block, c.Block.Address, c.Block.Size))
                    throw new Win32Exception(Marshal.GetLastWin32Error(), "Windows could not reconstruct the update.");
            return result;
        }

#if PACKER
        [StructLayout(LayoutKind.Sequential)]
        private struct Output
        {
            public IntPtr Address;
            public UIntPtr Size;
        }

        [DefaultDllImportSearchPaths(DllImportSearchPath.System32)]
        [DllImport("msdelta.dll", SetLastError=true, ExactSpelling=true)]
        private static extern bool CreateDeltaB(long type, long flags, long reset, Input source,
            Input target, Input sourceOptions, Input targetOptions, Input options,
            IntPtr stamp, uint hashAlgorithm, out Output patch);

        [DefaultDllImportSearchPaths(DllImportSearchPath.System32)]
        [DllImport("msdelta.dll", SetLastError=true, ExactSpelling=true)]
        private static extern bool DeltaFree(IntPtr data);

        internal static byte[] Make(byte[] source, byte[] target, long fileType)
        {
            // The verified x64 engine exceeds MSDelta's 32 MiB default.
            // Bound both inputs explicitly before requesting the larger mode.
            if (source.Length > 128 * 1024 * 1024 || target.Length > 128 * 1024 * 1024)
                throw new InvalidDataException("Oversized executable.");
            const long IgnoreFileSizeLimit = 0x00020000;
            var empty = new Input();
            Output output;
            using (var a = new Pin(source))
            using (var b = new Pin(target))
            {
                if (!CreateDeltaB(fileType, IgnoreFileSizeLimit, 0, a.Block, b.Block, empty, empty, empty,
                        IntPtr.Zero, 0, out output))
                    throw new Win32Exception(Marshal.GetLastWin32Error());
            }
            try
            {
                var bytes = new byte[checked((int)output.Size.ToUInt64())];
                Marshal.Copy(output.Address, bytes, 0, bytes.Length);
                return bytes;
            }
            finally { DeltaFree(output.Address); }
        }
#endif
#endif
    }
}
