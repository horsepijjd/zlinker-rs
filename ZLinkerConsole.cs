using System;
using System.Collections.Generic;
using System.Diagnostics;
using System.Drawing;
using System.IO;
using System.Net;
using System.Windows.Forms;

public sealed class ZLinkerConsole : Form
{
    readonly TextBox address = new TextBox { Name = "Address", Text = "127.0.0.1", Width = 120 };
    readonly NumericUpDown port = new NumericUpDown { Name = "Port", Minimum = 1, Maximum = 65535, Value = 7845 };
    readonly NumericUpDown stockSram = new NumericUpDown { Name = "StockSram", Maximum = 131072, Width = 80 };
    readonly Button start = new Button { Name = "Start", Text = "Start", AutoSize = true };
    readonly ComboBox version = new ComboBox { Name = "Version", DropDownStyle = ComboBoxStyle.DropDownList, Width = 75 };
    readonly CheckBox[] pads = new CheckBox[5];
    readonly CheckBox publicRooms = new CheckBox { Name = "PublicRooms", Text = "Public lobby and rooms", AutoSize = true };
    readonly CheckBox monitor = new CheckBox { Name = "Monitor", Text = "Monitor packets", AutoSize = true };
    readonly Button copy = new Button { Name = "Copy", Text = "Copy traffic", AutoSize = true };
    readonly Button lobby = new Button { Name = "Lobby", Text = "Lobby console", Enabled = false, AutoSize = true };
    readonly Form lobbyWindow = new Form { Text = "Public lobby console", Size = new Size(680, 440) };
    readonly ListBox users = Log("Users"), games = Log("Games"), chat = Log("LobbyChat");
    readonly TextBox chatInput = new TextBox { Name = "LobbyInput", Dock = DockStyle.Fill, MaxLength = 200 };
    readonly List<string> userRows = new List<string>(), gameRows = new List<string>();
    DateTime nextRoster;
    readonly ListBox connections = Log("Connections");
    readonly ListBox traffic = Log("Traffic");
    readonly Queue<string> messages = new Queue<string>();
    readonly Timer timer = new Timer { Interval = 100 };
    readonly string executable;
    Process server;
    bool applying;
    int acceptedPads = 31;
    string acceptedVersion = "auto";

    static ListBox Log(string name)
    {
        return new ListBox { Name = name, Dock = DockStyle.Fill, HorizontalScrollbar = true, IntegralHeight = false };
    }

    static FlowLayoutPanel Row(params Control[] controls)
    {
        var row = new FlowLayoutPanel { AutoSize = true, Dock = DockStyle.Fill, WrapContents = false };
        row.Controls.AddRange(controls);
        return row;
    }

    static Label Caption(string value)
    {
        return new Label { Text = value, AutoSize = true, Margin = new Padding(3, 6, 3, 3) };
    }

    public ZLinkerConsole(string executable) : this(executable, Clipboard.SetText) {}

    public ZLinkerConsole(string executable, Action<string> copyText)
    {
        this.executable = executable;
        Text = "ZLinker";
        ClientSize = new Size(760, 465);
        MinimumSize = new Size(650, 380);
        AutoScaleMode = AutoScaleMode.Font;
        var layout = new TableLayoutPanel { Dock = DockStyle.Fill, ColumnCount = 1, RowCount = 6, Padding = new Padding(8) };
        Controls.Add(layout);
        version.Items.AddRange(new object[] { "auto", "136", "137", "138", "142" });
        version.SelectedIndex = 0;
        port.Width = 75;
        layout.Controls.Add(Row(Caption("Listen address"), address, Caption("Port"), port,
            Caption("Stock SRAM bytes (0 = auto)"), stockSram, start), 0, 0);
        var players = Row(Caption("Version"), version, Caption("Available controllers"));
        for (int i = 0; i < pads.Length; i++) {
            pads[i] = new CheckBox { Name = "Pad" + (i + 1), Text = "P" + (i + 1), Checked = true, AutoSize = true };
            pads[i].CheckedChanged += delegate { if (!applying) Send("pads " + PadMask()); };
            players.Controls.Add(pads[i]);
        }
        layout.Controls.Add(players, 0, 1);
        layout.Controls.Add(Caption("Connections and server events"), 0, 2);
        layout.Controls.Add(connections, 0, 3);
        layout.Controls.Add(Row(monitor, copy, publicRooms, lobby), 0, 4);
        layout.Controls.Add(traffic, 0, 5);
        for (int i = 0; i < 6; i++)
            layout.RowStyles.Add(i == 3 || i == 5 ? new RowStyle(SizeType.Percent, 50) : new RowStyle(SizeType.AutoSize));
        start.Click += delegate { if (server == null) StartServer(); else Send("stop"); };
        version.SelectedIndexChanged += delegate { if (!applying) Send("version " + version.Text); };
        monitor.CheckedChanged += delegate { Send("monitor " + (monitor.Checked ? "on" : "off")); };
        copy.Click += delegate {
            var lines = new string[traffic.Items.Count];
            traffic.Items.CopyTo(lines, 0);
            if (lines.Length > 0) {
                try { copyText(string.Join(Environment.NewLine, lines)); }
                catch (System.Runtime.InteropServices.ExternalException e) { Append(connections, e.Message); }
            }
        };
        var panel = new TableLayoutPanel { Dock = DockStyle.Fill, ColumnCount = 2, RowCount = 5, Padding = new Padding(8) };
        panel.ColumnStyles.Add(new ColumnStyle(SizeType.Percent, 50));
        panel.ColumnStyles.Add(new ColumnStyle(SizeType.Percent, 50));
        foreach (int weight in new int[] { 0, 45, 0, 55, 0 })
            panel.RowStyles.Add(weight == 0 ? new RowStyle(SizeType.AutoSize) : new RowStyle(SizeType.Percent, weight));
        panel.Controls.Add(Caption("Users"), 0, 0);
        panel.Controls.Add(Caption("Games"), 1, 0);
        panel.Controls.Add(users, 0, 1);
        panel.Controls.Add(games, 1, 1);
        panel.Controls.Add(Caption("Lobby chat and command replies"), 0, 2);
        panel.Controls.Add(chat, 0, 3);
        panel.SetColumnSpan(chat, 2);
        var submit = new Button { Text = "Send", Name = "LobbySend", AutoSize = true };
        var inputRow = new TableLayoutPanel { Dock = DockStyle.Fill, ColumnCount = 2, AutoSize = true };
        inputRow.ColumnStyles.Add(new ColumnStyle(SizeType.Percent, 100));
        inputRow.ColumnStyles.Add(new ColumnStyle(SizeType.AutoSize));
        inputRow.Controls.Add(chatInput, 0, 0);
        inputRow.Controls.Add(submit, 1, 0);
        panel.Controls.Add(inputRow, 0, 4);
        panel.SetColumnSpan(inputRow, 2);
        lobbyWindow.Controls.Add(panel);
        lobbyWindow.AcceptButton = submit;
        games.DoubleClick += delegate {
            var row = games.SelectedItem as string;
            if (row != null) Send("say /J " + row.Split(' ')[0]);
        };
        submit.Click += delegate {
            if (chatInput.Text.Trim().Length == 0) return;
            Send("say " + chatInput.Text);
            chatInput.Clear();
            chatInput.Focus();
        };
        lobby.Click += delegate {
            if (!lobbyWindow.Visible) lobbyWindow.Show(this);
            lobbyWindow.Activate();
            chatInput.Focus();
            nextRoster = DateTime.MinValue;
        };
        lobbyWindow.FormClosing += delegate(object sender, FormClosingEventArgs e) {
            if (e.CloseReason == CloseReason.UserClosing) { e.Cancel = true; lobbyWindow.Hide(); }
        };
        timer.Tick += delegate { RefreshLog(); };
        timer.Start();
        FormClosed += delegate {
            timer.Stop();
            if (server != null) {
                Send("stop");
                if (!server.WaitForExit(2000)) server.Kill();
                server.Dispose();
            }
            lobbyWindow.Dispose();
            timer.Dispose();
        };
    }

    int PadMask()
    {
        int mask = 0;
        for (int i = 0; i < pads.Length; i++) if (pads[i].Checked) mask |= 1 << i;
        return mask;
    }

    void Send(string command)
    {
        if (server == null || server.HasExited) return;
        try { server.StandardInput.WriteLine(command); }
        catch (IOException e) { Append(connections, e.Message); }
    }

    void StartServer()
    {
        IPAddress ip;
        if (!IPAddress.TryParse(address.Text, out ip)) { Append(connections, "Enter a numeric listen address."); return; }
        string bind = new IPEndPoint(ip, (int)port.Value).ToString();
        string args = "--control --bind " + bind;
        if (publicRooms.Checked) {
            string config = Path.Combine(Path.GetDirectoryName(executable), "zlinker.conf");
            args += File.Exists(config) ? " --config \"" + config + "\"" : " --public";
        } else {
            args += " --private";
        }
        if (stockSram.Value > 0) args += " --sram-bytes " + stockSram.Value;
        var info = new ProcessStartInfo(executable, args) {
            UseShellExecute = false, CreateNoWindow = true, RedirectStandardInput = true,
            RedirectStandardOutput = true, RedirectStandardError = true
        };
        var child = new Process { StartInfo = info };
        child.OutputDataReceived += Receive;
        child.ErrorDataReceived += Receive;
        try { child.Start(); }
        catch (System.ComponentModel.Win32Exception e) { child.Dispose(); Append(connections, e.Message); return; }
        server = child;
        child.BeginOutputReadLine();
        child.BeginErrorReadLine();
        start.Text = "Stop";
        lobby.Enabled = publicRooms.Checked;
        users.Items.Clear(); games.Items.Clear(); chat.Items.Clear();
        publicRooms.Enabled = address.Enabled = port.Enabled = stockSram.Enabled = false;
        acceptedPads = 31;
        acceptedVersion = "auto";
        Send("version " + version.Text);
        Send("pads " + PadMask());
        Send("monitor " + (monitor.Checked ? "on" : "off"));
    }

    void Receive(object source, DataReceivedEventArgs e)
    {
        if (e.Data == null) return;
        lock (messages) {
            if (messages.Count < 2048 || !e.Data.StartsWith("traffic ")) messages.Enqueue(e.Data);
        }
    }

    static void Append(ListBox log, string text)
    {
        if (log.Items.Count >= 512) log.Items.RemoveAt(0);
        log.Items.Add(text);
        log.TopIndex = log.Items.Count - 1;
    }

    static void UpdateRoster(ListBox list, List<string> rows)
    {
        if (list.Items.Count == rows.Count) {
            int i = 0;
            while (i < rows.Count && rows[i] == (string)list.Items[i]) i++;
            if (i == rows.Count) return;
        }
        object selected = list.SelectedItem;
        int top = list.TopIndex;
        list.BeginUpdate();
        list.Items.Clear();
        list.Items.AddRange(rows.ToArray());
        list.SelectedItem = selected;
        if (list.Items.Count > 0) list.TopIndex = Math.Min(Math.Max(0, top), list.Items.Count - 1);
        list.EndUpdate();
    }

    void RefreshLog()
    {
        if (server != null && server.HasExited) {
            server.WaitForExit(); // Finish asynchronous stdout/stderr reads.
            Append(connections, "Server stopped (exit " + server.ExitCode + ").");
            server.Dispose();
            server = null;
            start.Text = "Start";
            lobby.Enabled = false;
            lobbyWindow.Hide();
            publicRooms.Enabled = address.Enabled = port.Enabled = stockSram.Enabled = true;
        }
        if (server != null && lobbyWindow.Visible && DateTime.UtcNow >= nextRoster) {
            Send("roster");
            nextRoster = DateTime.UtcNow.AddSeconds(1);
        }
        string[] lines;
        lock (messages) { lines = messages.ToArray(); messages.Clear(); }
        traffic.BeginUpdate();
        foreach (string line in lines) {
            if (line == "op-begin") { userRows.Clear(); gameRows.Clear(); continue; }
            if (line.StartsWith("op-user ")) { userRows.Add(line.Substring(8)); continue; }
            if (line.StartsWith("op-game ")) { gameRows.Add(line.Substring(8)); continue; }
            if (line == "op-end") { UpdateRoster(users, userRows); UpdateRoster(games, gameRows); continue; }
            if (line.StartsWith("op-chat ")) { Append(chat, line.Substring(8)); continue; }
            if (line.StartsWith("traffic ")) { Append(traffic, line); continue; }
            Append(connections, line);
            if (line.StartsWith("applied pads ")) acceptedPads = int.Parse(line.Substring(13));
            if (line.StartsWith("applied version ")) acceptedVersion = line.Substring(16);
            applying = true;
            if (line.StartsWith("rejected pads "))
                for (int i = 0; i < pads.Length; i++) pads[i].Checked = (acceptedPads & (1 << i)) != 0;
            if (line.StartsWith("rejected version ")) version.SelectedItem = acceptedVersion;
            applying = false;
        }
        traffic.EndUpdate();
    }

    [STAThread]
    static void Main()
    {
        Application.EnableVisualStyles();
        Application.Run(new ZLinkerConsole(Path.Combine(AppDomain.CurrentDomain.BaseDirectory, "zlinker-private.exe")));
    }
}
