//go:build wox_ui_smoke

package installed_test

import (
	"archive/zip"
	"context"
	"database/sql"
	"encoding/json"
	"fmt"
	"io"
	"net"
	"os"
	"os/exec"
	"path/filepath"
	"runtime"
	"strconv"
	"strings"
	"testing"
	"time"

	_ "github.com/mattn/go-sqlite3"
	"github.com/stretchr/testify/require"

	"wox/test/automationdriver"
	"wox/test/smoke"
	ui "wox/ui/runtime"
	"wox/ui/widget"
)

func TestInstalledNote(t *testing.T) {
	const id = "4d8b0a4e-1fd5-4d96-9c51-6d64793683fa"
	root := t.TempDir()
	userDir := filepath.Join(root, "user-data")
	pkg := os.Getenv("WOX_NOTE_PACKAGE")
	z, err := zip.OpenReader(pkg)
	require.NoError(t, err)
	defer z.Close()
	for _, f := range z.File {
		if f.FileInfo().IsDir() {
			continue
		}
		require.True(t, filepath.IsLocal(f.Name))
		path := filepath.Join(userDir, "plugins", "Note", f.Name)
		require.NoError(t, os.MkdirAll(filepath.Dir(path), 0700))
		r, err := f.Open()
		require.NoError(t, err)
		bytes, err := io.ReadAll(r)
		require.NoError(t, err)
		require.NoError(t, r.Close())
		require.NoError(t, os.WriteFile(path, bytes, 0600))
	}
	db, err := sql.Open("sqlite3", filepath.Join(userDir, "wox.db"))
	require.NoError(t, err)
	defer db.Close()
	_, err = db.Exec("CREATE TABLE plugin_settings (plugin_id text, key text, value text, is_local numeric NOT NULL DEFAULT false, PRIMARY KEY (plugin_id,key))")
	require.NoError(t, err)
	_, err = db.Exec("CREATE TABLE wox_settings(key TEXT PRIMARY KEY,value TEXT)")
	require.NoError(t, err)
	_, err = db.Exec("INSERT INTO wox_settings VALUES(?,?)", "MainHotkey@"+runtime.GOOS, "ctrl+shift+alt+f12")
	require.NoError(t, err)
	_, err = db.Exec("INSERT INTO plugin_settings VALUES (?,?,?,0)", id, "note:legacy", `{"schemaVersion":1,"id":"legacy","createdAt":1,"updatedAt":1,"revision":"old","importFingerprint":"seeded","document":{"version":1,"blocks":[{"id":"old-block","type":"paragraph","text":"Wox 功能"},{"id":"feature","type":"heading1","text":"Feature"},{"id":"one","type":"task","text":"支持在桌面创建快捷方式"},{"id":"two","type":"task","text":"为文件搜索添加语法示例"},{"id":"three","type":"task","text":"更新插件的托盘图标和提示"},{"id":"spacer","type":"paragraph","text":""},{"id":"seo","type":"heading1","text":"SEO"},{"id":"publish","type":"task","text":"发布 LocalSend 插件介绍"},{"id":"spacer2","type":"paragraph","text":""},{"id":"done","type":"heading1","text":"Done"},{"id":"complete","type":"task","text":"支持从剪贴板粘贴附件","checked":true},{"id":"task","type":"task","text":"Carry forward 顺序复制，进入顺序复制模式，标记为1, 2, 3, 4, 5的将按照这个顺序复制，并且继续加长保证在默认笔记窗口宽度下折成多行","checked":true}]}}`)
	require.NoError(t, err)
	_, err = db.Exec("INSERT INTO plugin_settings VALUES (?,?,?,0)", id, "group:g1", `{"id":"g1","name":"Work","order":0,"parentId":""}`)
	require.NoError(t, err)
	// Other root notes keep the sidebar populated independently of the open document.
	const longSidebarTitle = "这是一个在笔记侧栏中无法完整显示的长标题，悬停后应该显示全文"
	for i, name := range []string{"发布清单", "快捷键", "sdfdf", longSidebarTitle} {
		key := fmt.Sprintf("sample-%d", i)
		value := fmt.Sprintf(`{"schemaVersion":1,"id":%q,"createdAt":1,"updatedAt":2,"revision":"seed","document":{"version":1,"blocks":[{"id":"title","type":"paragraph","text":%q}]}}`, key, name)
		_, err = db.Exec("INSERT INTO plugin_settings VALUES (?,?,?,0)", id, "note:"+key, value)
		require.NoError(t, err)
	}
	_, err = db.Exec("INSERT INTO plugin_settings VALUES(?,?,?,1)", id, "windowBounds:legacy", `{"X":130,"Y":95,"Width":754,"Height":572}`)
	require.NoError(t, err)
	// Exercise the tool through the real Node host and Core schema validation.
	probeDir := filepath.Join(userDir, "plugins", "single-file")
	require.NoError(t, os.MkdirAll(probeDir, 0700))
	require.NoError(t, os.WriteFile(filepath.Join(probeDir, "Wox.Plugin.NoteImportProbe.js"), []byte(noteImportProbe), 0600))
	old := filepath.Join(userDir, "notes", "attachments")
	require.NoError(t, os.MkdirAll(old, 0700))
	require.NoError(t, os.WriteFile(filepath.Join(old, "previous.png"), []byte("legacy bytes"), 0600))
	port, err := net.Listen("tcp", "127.0.0.1:0")
	require.NoError(t, err)
	n := port.Addr().(*net.TCPAddr).Port
	port.Close()
	ctx, cancel := context.WithTimeout(context.Background(), 55*time.Second)
	defer cancel()
	p, err := automationdriver.Launch(ctx, os.Getenv("WOX_GO_UI_SMOKE_BINARY"), automationdriver.LaunchOptions{Environment: []string{"WOX_TEST_DATA_DIR=" + root, "WOX_TEST_USER_DIR=" + userDir, "WOX_TEST_SKIP_ONBOARDING=true", "WOX_TEST_DISABLE_TELEMETRY=true", fmt.Sprintf("WOX_TEST_SERVER_PORT=%d", n), "WOX_SUPERVISOR_CONTROL_ADDRESS=" + filepath.Join(root, "ctl.sock")}})
	require.NoError(t, err)
	defer p.Close()
	t.Cleanup(func() {
		if t.Failed() {
			b, _ := os.ReadFile(filepath.Join(root, "log", "wox.log"))
			lines := strings.Split(string(b), "\n")
			for _, l := range lines {
				if strings.Contains(strings.ToLower(l), "note") || strings.Contains(l, id) || strings.Contains(l, "ERR") {
					t.Log(l)
				}
			}
		}
	})
	migrated, err := os.ReadFile(filepath.Join(userDir, "plugin-data", id, "attachments", "previous.png"))
	require.NoError(t, err)
	require.Equal(t, "legacy bytes", string(migrated))
	c := p.Client
	smoke.ShowLauncher(t, ctx, c)
	// The launcher can publish an intermediate snapshot while its external host is starting.
	findResult := func(query, label string) string {
		t.Helper()
		var snapshot widget.AutomationSnapshot
		deadline := time.Now().Add(12 * time.Second)
		for time.Now().Before(deadline) {
			snapshot = smoke.ReplaceLauncherQuery(t, ctx, c, query)
			for _, node := range snapshot.Tree.Nodes {
				if strings.HasPrefix(node.AutomationID, "launcher.result.") && strings.Contains(node.Label, label) {
					return node.AutomationID
				}
			}
			time.Sleep(150 * time.Millisecond)
		}
		t.Fatalf("missing %q in %q: %s", label, query, automationdriver.DescribeSnapshot(snapshot))
		return ""
	}
	findResult("noteimportprobe check", "conflict,new")
	row := findResult("note search Wox 功能", "Wox 功能")
	launcherFrame, err := c.Bounds(ctx)
	require.NoError(t, err)
	require.NoError(t, c.Perform(ctx, row, ui.AccessibilityActionActivate, ""))
	_, err = c.WaitForWindowState(ctx, "plugin-window", func(s automationdriver.WindowState) bool { return s.Visible })
	require.NoError(t, err)
	require.NoError(t, c.FocusInstance(ctx, "plugin-window"))
	_, err = c.WaitFor(ctx, func(s widget.AutomationSnapshot) bool {
		for _, n := range s.Tree.Nodes {
			if n.Role == ui.AccessibilityRoleTextField && n.Focused && strings.Contains(n.Value, "Wox 功能") {
				return true
			}
		}
		return false
	})
	require.NoError(t, err)
	_, err = c.WaitFor(ctx, func(s widget.AutomationSnapshot) bool {
		for _, n := range s.Tree.Nodes {
			for i, line := range n.TextLines {
				if strings.Contains(line.Text, "Carry forward") && strings.Contains(line.Text, "☑") && i+1 < len(n.TextLines) {
					return line.Indent == 0 && n.TextLines[i+1].Indent > 0 && !strings.Contains(n.TextLines[i+1].Text, "☑")
				}
			}
		}
		return false
	})
	require.NoError(t, err)
	// The navigation and title must share one window with the edited document.
	layout, err := c.WaitFor(ctx, func(s widget.AutomationSnapshot) bool {
		var editor, search ui.Rect
		for _, n := range s.Tree.Nodes {
			if n.Role == ui.AccessibilityRoleTextField && strings.Contains(n.AutomationID, "/k:search/") {
				search = n.Bounds
			}
			if n.Role == ui.AccessibilityRoleTextField && strings.Contains(n.Value, "Wox 功能") {
				editor = n.Bounds
			}
		}
		return search.Width > 0 && editor.X > search.X+search.Width
	})
	require.NoError(t, err, automationdriver.DescribeSnapshot(layout))
	if path := os.Getenv("WOX_NOTE_CAPTURE"); path != "" {
		require.NoError(t, c.Capture(ctx, path))
	}
	hoverTitle := func(id string) {
		t.Helper()
		for _, n := range layout.Tree.Nodes {
			if strings.HasSuffix(n.AutomationID, "/k:open%2F"+id+"/column#press") {
				require.NoError(t, c.MovePointer(ctx, ui.Point{X: n.Bounds.X + n.Bounds.Width/2, Y: n.Bounds.Y + n.Bounds.Height/2}))
				return
			}
		}
		t.Fatalf("missing sidebar row %s", id)
	}
	hoverTitle("sample-3")
	_, err = c.WaitFor(ctx, func(s widget.AutomationSnapshot) bool {
		for _, n := range s.Tree.Nodes {
			if strings.HasSuffix(n.AutomationID, "/tooltip/hint") && n.Label == longSidebarTitle {
				return true
			}
		}
		return false
	})
	require.NoError(t, err)
	hoverTitle("sample-2")
	// Check after the same dwell that reveals the truncated neighbor.
	time.Sleep(500 * time.Millisecond)
	afterHover, err := c.Snapshot(ctx)
	require.NoError(t, err)
	for _, n := range afterHover.Tree.Nodes {
		require.False(t, strings.HasSuffix(n.AutomationID, "/tooltip/hint"), "unexpected tooltip on a complete title: %s", n.Label)
	}
	primary := ui.KeyModifierControl
	if runtime.GOOS == "darwin" {
		primary = ui.KeyModifierMeta
	}
	require.NoError(t, c.PressKey(ctx, "=", primary))
	require.Eventually(t, func() bool {
		var value string
		return db.QueryRow("SELECT value FROM plugin_settings WHERE plugin_id=? AND key=? AND is_local=1", id, "zoom:legacy").Scan(&value) == nil && value == "1.10"
	}, 5*time.Second, 50*time.Millisecond)
	// Move and resize the native window across the launcher's position before closing it.
	moved := ui.Rect{X: launcherFrame.X + 20, Y: launcherFrame.Y - 100, Width: 762, Height: 568}
	require.NoError(t, c.SetBounds(ctx, moved))
	actual, err := c.Bounds(ctx)
	require.NoError(t, err)
	require.NoError(t, c.EnterText(ctx, " updated"))
	require.NoError(t, c.PressKey(ctx, ui.KeyEscape, 0))
	require.Eventually(t, func() bool {
		var raw string
		return db.QueryRow("SELECT value FROM plugin_settings WHERE plugin_id=? AND key=?", id, "note:legacy").Scan(&raw) == nil && strings.Contains(raw, "updated") && strings.Contains(raw, "old-block") && strings.Contains(raw, "Carry forward")
	}, 6*time.Second, 50*time.Millisecond)
	// Reopen the same saved note and select an existing group through the plugin's own window.
	require.NoError(t, c.FocusInstance(ctx, "primary"))
	smoke.ShowLauncher(t, ctx, c)
	row = findResult("note search updated", "Wox 功能")
	require.NoError(t, c.Perform(ctx, row, ui.AccessibilityActionActivate, ""))
	_, err = c.WaitForWindowState(ctx, "plugin-window", func(s automationdriver.WindowState) bool { return s.Visible })
	require.NoError(t, err)
	require.NoError(t, c.FocusInstance(ctx, "plugin-window"))
	// The close event contains the user-visible native frame, including its display.
	var boundsJSON string
	require.NoError(t, db.QueryRow("SELECT value FROM plugin_settings WHERE plugin_id=? AND key=? AND is_local=1", id, "windowBounds:legacy").Scan(&boundsJSON))
	var saved struct {
		X, Y, Width, Height float64
		DisplayID           string
	}
	require.NoError(t, json.Unmarshal([]byte(boundsJSON), &saved))
	require.InDelta(t, actual.X, saved.X, 1)
	require.InDelta(t, actual.Y, saved.Y, 1)
	require.InDelta(t, 762, saved.Width, 2)
	require.InDelta(t, 568, saved.Height, 2)
	reopened, err := c.Bounds(ctx)
	require.NoError(t, err)
	require.InDelta(t, actual.X, reopened.X, 1)
	require.InDelta(t, actual.Y, reopened.Y, 1)
	require.InDelta(t, actual.Width, reopened.Width, 1)
	require.InDelta(t, actual.Height, reopened.Height, 1)
	if runtime.GOOS == "darwin" {
		require.NotEmpty(t, saved.DisplayID)
		require.NoError(t, c.FocusInstance(ctx, "primary"))
		smoke.ShowLauncher(t, ctx, c)
		stats, err := c.RuntimeStats(ctx)
		require.NoError(t, err)
		// WindowServer reports front-to-back order, bounds in points and native levels.
		// Stage Manager may uniformly scale the window group. Match its distinct aspect ratio
		// within this isolated process; compare overlap and levels in WindowServer coordinates.
		const query = `ObjC.import("CoreGraphics"); function run(a) {
		  const ws=ObjC.deepUnwrap(ObjC.castRefToObject($.CGWindowListCopyWindowInfo(17,0))).filter(w=>w.kCGWindowOwnerPID===Number(a[0]));
		  const i=ws.findIndex(w=>{const r=w.kCGWindowBounds; return r.Width>300 && Math.abs(r.Width-r.Height*Number(a[1])/Number(a[2]))<=2});
		  if(i<0)return JSON.stringify(ws.map(w=>[w.kCGWindowLayer,w.kCGWindowBounds]));
		  const doc=ws[i], b=doc.kCGWindowBounds;
		  return ws.some((w,j)=>{const r=w.kCGWindowBounds;return j<i && doc.kCGWindowLayer>0 && w.kCGWindowLayer>doc.kCGWindowLayer && r.Width>300 &&
		    r.X<b.X+b.Width && r.X+r.Width>b.X && r.Y<b.Y+b.Height && r.Y+r.Height>b.Y}) ? "true" : JSON.stringify(ws.map(w=>[w.kCGWindowLayer,w.kCGWindowBounds]));
		}`
		require.Eventually(t, func() bool {
			out, err := exec.CommandContext(ctx, "/usr/bin/osascript", "-l", "JavaScript", "-e", query, strconv.Itoa(stats.PID), fmt.Sprint(saved.Width), fmt.Sprint(saved.Height)).CombinedOutput()
			if err != nil || strings.TrimSpace(string(out)) != "true" {
				t.Logf("order: pid %d, bounds %+v: %v %s", stats.PID, saved, err, out)
			}
			return err == nil && strings.TrimSpace(string(out)) == "true"
		}, 6*time.Second, 200*time.Millisecond, "launcher must be in front of the overlapping pinned document")
		require.NoError(t, c.Hide(ctx))
		require.NoError(t, c.FocusInstance(ctx, "plugin-window"))
	}
	press := func(key string) {
		var target string
		_, err := c.WaitFor(ctx, func(s widget.AutomationSnapshot) bool {
			for _, n := range s.Tree.Nodes {
				if strings.Contains(n.AutomationID, "/k:"+key+"/icon-button") {
					target = n.AutomationID
					return true
				}
			}
			return false
		})
		require.NoError(t, err)
		require.NoError(t, c.Perform(ctx, target, ui.AccessibilityActionActivate, ""))
	}
	press("menu")
	var moveID string
	_, err = c.WaitFor(ctx, func(s widget.AutomationSnapshot) bool {
		for _, n := range s.Tree.Nodes {
			if strings.HasSuffix(n.AutomationID, "/k:menu/icon-button/context-menu/item:2") && n.Label != "" {
				moveID = n.AutomationID
				return true
			}
		}
		return false
	})
	require.NoError(t, err)
	require.NoError(t, c.Perform(ctx, moveID, ui.AccessibilityActionActivate, ""))
	// Wait for a destination in the move panel. The browse tree also has a row named Work.
	var groupID string
	_, err = c.WaitFor(ctx, func(s widget.AutomationSnapshot) bool {
		for _, n := range s.Tree.Nodes {
			if n.Label == "Work" && strings.HasSuffix(n.AutomationID, "/k:group%2Fg1/button") {
				groupID = n.AutomationID
				return true
			}
		}
		return false
	})
	require.NoError(t, err)
	require.NoError(t, c.Perform(ctx, groupID, ui.AccessibilityActionActivate, ""))
	require.Eventually(t, func() bool {
		var raw string
		return db.QueryRow("SELECT value FROM plugin_settings WHERE plugin_id=? AND key=?", id, "placement:legacy").Scan(&raw) == nil && strings.Contains(raw, "g1")
	}, 5*time.Second, 50*time.Millisecond)
	// Perform a real primary-pointer drag from a note into a collapsed folder.
	var start, end ui.Point
	_, err = c.WaitFor(ctx, func(s widget.AutomationSnapshot) bool {
		start, end = ui.Point{}, ui.Point{}
		for _, n := range s.Tree.Nodes {
			middle := ui.Point{X: n.Bounds.X + n.Bounds.Width/2, Y: n.Bounds.Y + n.Bounds.Height/2}
			if strings.HasSuffix(n.AutomationID, "/k:open%2Fsample-0/column#press") {
				start = middle
			}
			if strings.HasSuffix(n.AutomationID, "/k:expand%2Fg1/column#press") {
				end = middle
			}
		}
		return start.X > 0 && end.X > 0
	})
	require.NoError(t, err)
	// A group context action presents an in-window modal over the same editor and sidebar.
	require.NoError(t, c.Pointer(ctx, ui.PointerEvent{Kind: ui.PointerDown, Button: ui.PointerButtonSecondary, Position: end}))
	require.NoError(t, c.Pointer(ctx, ui.PointerEvent{Kind: ui.PointerUp, Button: ui.PointerButtonSecondary, Position: end}))
	var removeID string
	_, err = c.WaitFor(ctx, func(s widget.AutomationSnapshot) bool {
		for _, n := range s.Tree.Nodes {
			if strings.HasSuffix(n.AutomationID, "/k:expand%2Fg1/column/context-menu/item:4") {
				removeID = n.AutomationID
				return true
			}
		}
		return false
	})
	require.NoError(t, err)
	require.NoError(t, c.Perform(ctx, removeID, ui.AccessibilityActionActivate, ""))
	_, err = c.WaitFor(ctx, func(s widget.AutomationSnapshot) bool {
		var dialog, cancelFocused bool
		for _, n := range s.Tree.Nodes {
			if n.Role == ui.AccessibilityRoleDialog && strings.Contains(n.Label, "Work") {
				dialog = n.Bounds.Width > 0 && n.Bounds.X > 0 && n.Bounds.Y > 0
			}
			if strings.HasSuffix(n.AutomationID, "/confirm-dialog/cancel") {
				cancelFocused = n.Focused
			}
		}
		return dialog && cancelFocused
	})
	require.NoError(t, err)
	if path := os.Getenv("WOX_NOTE_DIALOG_CAPTURE"); path != "" {
		require.NoError(t, c.Capture(ctx, path))
	}
	require.NoError(t, c.PressKey(ctx, ui.KeyEscape, 0))
	_, err = c.WaitFor(ctx, func(s widget.AutomationSnapshot) bool {
		var group bool
		for _, n := range s.Tree.Nodes {
			if n.Role == ui.AccessibilityRoleDialog {
				return false
			}
			if strings.HasSuffix(n.AutomationID, "/k:expand%2Fg1/column#press") {
				group = true
			}
		}
		return group
	})
	require.NoError(t, err)
	require.NoError(t, c.Pointer(ctx, ui.PointerEvent{Kind: ui.PointerDown, Button: ui.PointerButtonPrimary, Position: start}))
	require.NoError(t, c.MovePointer(ctx, end))
	// Wait with the button held. Entering the folder must reveal its existing child before release.
	_, err = c.WaitFor(ctx, func(s widget.AutomationSnapshot) bool {
		for _, n := range s.Tree.Nodes {
			if strings.HasSuffix(n.AutomationID, "/k:open%2Flegacy/column#press") {
				return true
			}
		}
		return false
	})
	require.NoError(t, err)
	require.NoError(t, c.Pointer(ctx, ui.PointerEvent{Kind: ui.PointerUp, Button: ui.PointerButtonPrimary, Position: end}))
	require.Eventually(t, func() bool {
		var value string
		return db.QueryRow("SELECT value FROM plugin_settings WHERE plugin_id=? AND key=?", id, "placement:sample-0").Scan(&value) == nil && strings.Contains(value, "g1")
	}, 5*time.Second, 50*time.Millisecond)
	require.NoError(t, c.PressKey(ctx, "p", primary))
	_, err = c.WaitFor(ctx, func(s widget.AutomationSnapshot) bool {
		for _, node := range s.Tree.Nodes {
			if node.Focused && strings.Contains(node.AutomationID, "/k:search/text-field") {
				return true
			}
		}
		return false
	})
	require.NoError(t, err)
	require.NoError(t, c.EnterText(ctx, "快捷键"))
	var selected string
	_, err = c.WaitFor(ctx, func(s widget.AutomationSnapshot) bool {
		selected = ""
		for _, node := range s.Tree.Nodes {
			if strings.Contains(node.AutomationID, "/k:open%2F") && strings.HasSuffix(node.AutomationID, "/column#press") {
				if node.Label != "快捷键" {
					return false
				}
				selected = node.AutomationID
			}
		}
		return selected != ""
	})
	require.NoError(t, err)
	require.NoError(t, c.PressKey(ctx, ui.KeyArrowDown, 0))
	require.NoError(t, c.PressKey(ctx, ui.KeyEnter, 0))
	_, err = c.WaitFor(ctx, func(s widget.AutomationSnapshot) bool {
		for _, node := range s.Tree.Nodes {
			if strings.HasSuffix(node.AutomationID, "/k:sample-1/markdown-editor") && strings.Contains(node.Value, "快捷键") {
				return true
			}
		}
		return false
	})
	require.NoError(t, err)
}

const noteImportProbe = `// {
//   "Id": "d537763c-6503-4cfc-8215-0fccefb00f29",
//   "Name": "Note import probe",
//   "Version": "1.0.0",
//   "MinWoxVersion": "2.5.0",
//   "Runtime": "NODEJS",
//   "TriggerKeywords": ["noteimportprobe"],
//   "SupportedOS": ["Windows", "Linux", "Macos"]
// }
module.exports.plugin = {
  async init(ctx, params) { this.api = params.API },
  async query(ctx) {
    const digest = "0".repeat(64)
    const items = ["seeded", "other"].map(fingerprint => ({fingerprint, titleHash: digest, bodyHash: digest}))
    const reply = await this.api.InvokePluginTool(ctx, {
      PluginId: "4d8b0a4e-1fd5-4d96-9c51-6d64793683fa", Name: "preview_note_imports", Arguments: {items}
    })
    return {Results: [{Title: reply.Error ? reply.Error.Code : reply.Output.statuses.join(","), Icon: {ImageType: "emoji", ImageData: "📝"}}]}
  }
}`
