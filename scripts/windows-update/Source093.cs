// SPDX-License-Identifier: GPL-3.0-or-later
using System;
using System.IO;

namespace VodkaPatch
{
    // The first 0.9.3 client looks for a native x64 update wizard. The later
    // client uses a ZIP. Never decide eligibility from the version alone.
    internal static class Source093
    {
        internal const string Engine = "29A6472AF3DFFF443AFA6A8DCEEF5FF6A8A65A680766BFE5199EADBFF4AC8B13";
        internal const string Launcher = "A9354FDA6DAAA46A7D10151ACD76C691FE9DAE931A436B84D88071A09B1A26B7";
        internal const string EarlyEngine = "010851CB01A140907518B30D3DA3DBDD109F868A02E38974844226E54166DB41";
        internal const string EarlyLauncher = "61DCADD94A7CAFC5CB4F88817DEE9BE58336AEE3EF4FF0C46BB90B031DCFE569";
        internal const int EngineSize = 42884608;
        internal const int LauncherSize = 21693440;
        internal const int EarlyLauncherSize = 21439488;
        private const string DictionaryHash = "2CC2012CB1E3581220F521BBC340D64902E4B425E347E7D64AABC9736CBFEA4E";

        // Only the two verified source engines have this layout. Build a
        // shared compression dictionary in memory, never change the input
        // or use these offsets on the replacement executable.
        internal static byte[] Dictionary(byte[] original)
        {
            string hash = Delta.Hash(original);
            if (original.Length != EngineSize || (hash != Engine && hash != EarlyEngine))
                throw new InvalidDataException("Unrecognized VODKA 0.9.3 engine.");
            var data = (byte[])original.Clone();
            Array.Clear(data, 296, 4);           // COFF timestamp
            Array.Clear(data, 20362345, 27);     // VODKA build stamp
            foreach (int offset in new[] { 30988484, 30988512, 30988540 })
                Array.Clear(data, offset, 4);    // debug directory timestamps
            Array.Clear(data, 30993916, 16);     // CodeView identifier
            if (Delta.Hash(data) != DictionaryHash)
                throw new InvalidDataException("Unexpected engine dictionary.");
            return data;
        }
    }
}
