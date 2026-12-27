// SPDX-License-Identifier: GPL-3.0-or-later
using System;
using System.Drawing;
using System.IO;
using System.Threading.Tasks;
using System.Windows.Forms;
using System.Reflection;
using System.Runtime.InteropServices;

[assembly: AssemblyTitle("VODKA 0.9.3 Update")]
[assembly: AssemblyProduct("VODKA")]
[assembly: AssemblyDescription("Update an existing 0.9.2 installation or restore its original files.")]
[assembly: AssemblyVersion("0.9.3.0")]
[assembly: AssemblyFileVersion("0.9.3.0")]
[assembly: AssemblyInformationalVersion("0.9.3")]
[assembly: DefaultDllImportSearchPaths(DllImportSearchPath.System32)]

namespace VodkaPatch
{
    internal sealed partial class Window : Form
    {
        private readonly Label heading = new Label();
        private readonly Label detail = new Label();
        private readonly Label status = new Label();
        private readonly Label path = new Label();
        private readonly Button choose = new Button();
        private readonly Button primary = new Button();
        private readonly Button cancel = new Button();
        private readonly ProgressBar bar = new ProgressBar();
        private readonly Pair pair;
        private Engine engine;
        private State detected;
        private bool busy, finished;
        private string folder;

        [STAThread]
        private static void Main()
        {
            Application.EnableVisualStyles();
            Application.SetCompatibleTextRenderingDefault(false);
            try { Application.Run(new Window(Pair.Open())); }
            catch (Exception err) { MessageBox.Show(err.Message, "VODKA update", MessageBoxButtons.OK, MessageBoxIcon.Error); }
        }

        private Window(Pair payload)
        {
            pair = payload;
            Text = "VODKA    /    Update 0.9.3";
            AutoScaleMode = AutoScaleMode.Dpi;
            StartPosition = FormStartPosition.CenterScreen;
            FormBorderStyle = FormBorderStyle.FixedDialog;
            MaximizeBox = false;
            MinimizeBox = true;
            BackColor = Color.FromArgb(24, 26, 31);
            ForeColor = Color.WhiteSmoke;
            Font = new Font("Segoe UI", 10);
            ClientSize = new Size(560, 346);
            Add(heading, 26, 19, 508, 48);
            heading.Font = new Font("Segoe UI", 19, FontStyle.Bold);
            Add(detail, 28, 78, 502, 57);
            Add(path, 28, 149, 391, 30);
            path.AutoEllipsis = true;
            path.TextAlign = ContentAlignment.MiddleLeft;
            path.ForeColor = Color.FromArgb(201, 206, 218);
            Add(choose, 427, 147, 103, 34);
            choose.Text = "Browse…";
            Add(bar, 28, 201, 502, 6);
            Add(status, 28, 219, 502, 56);
            Add(cancel, 248, 286, 105, 36);
            Add(primary, 363, 286, 167, 36);
            cancel.Text = "Cancel";
            CancelButton = cancel;
            primary.BackColor = Color.FromArgb(255, 181, 111);
            primary.ForeColor = Color.FromArgb(29, 24, 18);
            primary.Font = new Font(Font, FontStyle.Bold);
            foreach (var button in new[] { primary, cancel, choose })
            {
                button.FlatStyle = FlatStyle.Flat;
                button.FlatAppearance.BorderColor = button == primary ? primary.BackColor : Color.DimGray;
            }
            foreach (var label in new[] { heading, detail, path, status }) label.UseMnemonic = false;
            status.ForeColor = Color.FromArgb(240, 195, 153);
            folder = Path.Combine(Environment.GetFolderPath(Environment.SpecialFolder.LocalApplicationData), "VODKA");
            cancel.Click += (o, e) => Close();
            choose.Click += Browse;
            primary.Click += Run;
            FormClosing += (o, e) => { if (busy) e.Cancel = true; };
            Shown += (o, e) => Inspect();
        }

        private void Add(Control c, int x, int y, int w, int h)
        {
            c.SetBounds(x, y, w, h);
            Controls.Add(c);
        }

        private void Browse(object sender, EventArgs e)
        {
            if (busy || finished) return;
            using (var dialog = new FolderBrowserDialog {
                Description = "Select the existing VODKA folder", ShowNewFolderButton = false, SelectedPath = folder })
            {
                if (dialog.ShowDialog(this) != DialogResult.OK) return;
                folder = dialog.SelectedPath;
            }
            Inspect();
        }

        private void LockUi(bool active)
        {
            busy = active;
            cancel.Enabled = !active;
            choose.Enabled = !active && !finished;
            primary.Enabled = !active;
        }

        private async void Inspect()
        {
            LockUi(true);
            heading.Text = "VODKA   /   0.9.3";
            path.Text = folder;
            detail.Text = "Checking the installed version and file integrity…";
            status.Text = "";
            primary.Text = "Checking…";
            bar.Value = 0;
            try
            {
                engine = new Engine(folder, pair);
                detected = await Task.Run(() => engine.Inspect());
                heading.Text = detected == State.Original ? "Update to 0.9.3" :
                    detected == State.Updated ? "0.9.3 is already installed" : "Finish your update";
                detail.Text = detected == State.Updated
                    ? "You can close this window, or restore both original 0.9.2 files. Your settings, saves and cache will stay in place."
                    : "Only the launcher and engine will change. Your settings, saves and cache will stay in place. A rollback copy is kept in the VODKA folder.";
                status.Text = "Close VODKA and its launcher before continuing.";
                primary.Text = detected == State.Updated ? "Restore 0.9.2" : "Update to 0.9.3";
                if (detected == State.Recovery)
                {
                    heading.Text = "Recover an interrupted update";
                    detail.Text = "A VODKA program file is missing. Both original files were verified. Restore 0.9.2 before trying again.";
                    primary.Text = "Restore 0.9.2";
                }
                if (detected == State.Updated) cancel.Text = "Close";
                else cancel.Text = "Cancel";
                LockUi(false);
                cancel.Focus();
            }
            catch (Exception ex)
            {
                detail.Text = "Choose a supported VODKA folder containing both original 0.9.2 files.";
                status.Text = ex.Message;
                engine = null;
                LockUi(false);
                primary.Enabled = false;
                primary.Text = "Update to 0.9.3";
            }
        }

        private async void Run(object sender, EventArgs args)
        {
            if (busy) return;
            if (finished) { Close(); return; }
            if (engine == null) return;
            bool install = detected != State.Updated && detected != State.Recovery;
            if (!install && MessageBox.Show(this, "Restore the original VODKA 0.9.2 engine and launcher?",
                    "Restore previous version", MessageBoxButtons.YesNo, MessageBoxIcon.Question,
                    MessageBoxDefaultButton.Button2) != DialogResult.Yes) return;
            LockUi(true);
            status.Text = install ? "Reconstructing both files and checking their hashes…" : "Checking the original files…";
            try
            {
                await Task.Run(() => engine.Run(detected, install, n =>
                    BeginInvoke((Action)(() => bar.Value = n))));
                finished = true;
                bar.Value = 100;
                heading.Text = install ? "Updated to 0.9.3" : "Restored 0.9.2";
                detail.Text = "You can start VODKA from your existing desktop shortcut.";
                status.Text = install ? "Keep this updater to restore 0.9.2 if needed." : "Both original files passed verification.";
                choose.Visible = false;
                cancel.Visible = false;
                primary.Text = "Done";
                LockUi(false);
            }
            catch (Exception ex)
            {
                status.Text = ex.Message;
                heading.Text = "Update paused";
                detail.Text = "Close VODKA and try again. If a file has changed, reopen this updater to check its version.";
                LockUi(false);
                bar.Value = 0;
            }
        }
    }
}
