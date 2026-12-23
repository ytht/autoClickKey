// 示例脚本：界面第三栏填入本文件的绝对路径即可
// 例如 D:\AIRoot\hunyuanAI\autoClickKey\scripts\demo.js
const a = new AutoClickKey();

// 1) 键盘：连按 3 次回车（每次间隔 500ms），最后发送“上箭头”
for (let i = 0; i < 3; i++) {
    a.sendKey("^M");
    a.delay(500);
}
a.sendKey("^[[A");

// 2) 鼠标与取色
const x = a.getPosX();          // 当前鼠标 X
const y = a.getPosY();          // 当前鼠标 Y
const color = a.getPosColor();  // 当前鼠标位置颜色，格式 "#RRGGBB"

a.moveTo(200, 200);             // 移动鼠标到 (200, 200)
a.delay(200);
a.leftClick();                  // 左键单击
a.delay(200);
a.rightClick();                 // 右键单击

// 3) 键组里也能写鼠标动作（第二栏同样支持）：
//    a.sendKey("~100{MoveTo:500,300}{LClick}")  // 移动到 (500,300) 后左键单击
//    a.sendKey("{RClick}")                      // 右键单击
