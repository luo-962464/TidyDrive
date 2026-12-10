using System;
using System.Diagnostics;
using System.IO;
using System.Windows.Forms;

namespace TidyDriveLauncher
{
    internal static class Program
    {
        [STAThread]
        private static int Main(string[] args)
        {
            try
            {
                string baseDir = AppDomain.CurrentDomain.BaseDirectory.TrimEnd('\\', '/');
                string srcDir = Path.Combine(baseDir, "src");
                string embedPyw = Path.Combine(baseDir, "runtime", "pythonw.exe");
                string embedPy = Path.Combine(baseDir, "runtime", "python.exe");
                string launchPyw = Path.Combine(baseDir, "launch.pyw");

                string pyExe = null;
                if (File.Exists(embedPyw))
                {
                    pyExe = embedPyw;
                }
                else if (File.Exists(embedPy))
                {
                    pyExe = embedPy;
                }
                else
                {
                    pyExe = FindOnPath("pythonw.exe") ?? FindOnPath("python.exe");
                }

                if (string.IsNullOrEmpty(pyExe))
                {
                    MessageBox.Show(
                        "未检测到内置 runtime\\pythonw.exe，且系统 PATH 中未找到 Python 3.12+。\n\n请先确认压缩包已完整解压（含 runtime 目录），或安装 Python 3.12+ 后重试。",
                        "TidyDrive · 磁盘轻收纳",
                        MessageBoxButtons.OK,
                        MessageBoxIcon.Warning
                    );
                    return 1;
                }

                string argLine = args != null && args.Length > 0
                    ? "-m disk_cleaner " + string.Join(" ", args)
                    : (File.Exists(launchPyw) ? "\"" + launchPyw + "\"" : "-m disk_cleaner --app");

                var psi = new ProcessStartInfo
                {
                    FileName = pyExe,
                    Arguments = argLine,
                    WorkingDirectory = baseDir,
                    UseShellExecute = false,
                    CreateNoWindow = true,
                    WindowStyle = ProcessWindowStyle.Hidden
                };
                psi.EnvironmentVariables["PYTHONUTF8"] = "1";
                if (Directory.Exists(srcDir))
                {
                    psi.EnvironmentVariables["PYTHONPATH"] = srcDir;
                }

                Process.Start(psi);
                return 0;
            }
            catch (Exception ex)
            {
                MessageBox.Show(
                    "启动 TidyDrive 时出错：\n" + ex.Message,
                    "TidyDrive · 启动失败",
                    MessageBoxButtons.OK,
                    MessageBoxIcon.Error
                );
                return 1;
            }
        }

        private static string FindOnPath(string exeName)
        {
            string pathEnv = Environment.GetEnvironmentVariable("PATH") ?? string.Empty;
            foreach (string rawDir in pathEnv.Split(';'))
            {
                string dir = rawDir.Trim().Trim('"');
                if (string.IsNullOrEmpty(dir)) continue;
                try
                {
                    string candidate = Path.Combine(dir, exeName);
                    if (File.Exists(candidate)) return candidate;
                }
                catch { }
            }
            return null;
        }
    }
}
