// SPDX-License-Identifier: GPL-3.0-or-later
#if PATCH_TEST
using System;
using System.Diagnostics;
using System.Drawing;
using System.IO;
using System.Threading;
using System.Windows.Forms;

namespace VodkaPatch
{
    internal sealed partial class Window
    {
        // Drive the real inspection and button handlers against Tests' disposable folder.
        // Exercise layout with a real window handle. Keep the test form transparent,
        // outside the desktop, absent from the taskbar and unable to take focus.
        protected override bool ShowWithoutActivation { get { return true; } }
        private void FinishProbe()
        {
            var watch = Stopwatch.StartNew();
            while (busy)
            {
                Application.DoEvents();
                if (watch.Elapsed.TotalSeconds > 60) throw new TimeoutException("Window operation did not finish.");
                Thread.Sleep(5);
            }
            Application.DoEvents();
        }

        private void Snapshot(string tag)
        {
            string destination = Path.Combine(AppDomain.CurrentDomain.BaseDirectory, "check-" + tag + ".png");
            using (var bmp = new Bitmap(Width, Height))
            using (var f = new FileStream(destination, FileMode.CreateNew, FileAccess.Write))
            {
                DrawToBitmap(bmp, new Rectangle(Point.Empty, Size));
                if (!primary.Visible || !heading.Visible || !path.Visible)
                    throw new InvalidOperationException("Test form was not laid out.");
                bmp.Save(f, System.Drawing.Imaging.ImageFormat.Png);
            }
        }

        internal static void Probe(string root, State? expected, Action<bool, string> verify, bool apply)
        {
            if (!Path.GetFileName(root).StartsWith("VODKA-fixture-", StringComparison.Ordinal))
                throw new InvalidOperationException("Isolated test folder required.");
            using (var window = new Window(Pair.Open()))
            {
                window.folder = root;
                window.Opacity = 0;
                window.ShowInTaskbar = false;
                window.StartPosition = FormStartPosition.Manual;
                window.Location = new Point(-30000, -30000);
                window.Show();
                verify(window.Handle != IntPtr.Zero && window.Opacity == 0 && !window.ContainsFocus, "private window");
                Application.DoEvents();
                window.FinishProbe();
                verify(window.path.Text == root && window.choose.Enabled && window.cancel.Enabled, "folder selection");
                if (expected == null)
                {
                    verify(!window.primary.Enabled && window.engine == null, "unsupported build cannot run");
                    window.Snapshot("unsupported");
                    return;
                }
                bool restore = expected == State.Updated || expected == State.Recovery;
                verify(window.engine != null && window.detected == expected && window.primary.Enabled, "recognized version");
                verify(window.primary.Text == (restore ? "Restore 0.9.2" : "Update to 0.9.3"), "correct action");
                window.Snapshot(expected.Value.ToString());
                if (!apply) return;
                if (expected != State.Original) throw new InvalidOperationException("Update expected.");
                window.Run(window.primary, EventArgs.Empty);
                verify(window.busy && !window.cancel.Enabled && !window.primary.Enabled, "blocked simultaneous input");
                window.FinishProbe();
                verify(window.finished && window.bar.Value == 100 && window.primary.Text == "Done", "complete");
                verify(window.heading.Text == "Updated to 0.9.3" && !window.choose.Enabled, "restart instructions");
                window.Snapshot("complete");
            }
        }
    }
}
#endif
