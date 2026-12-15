# 在 freecad.exe(离屏)里跑编译器, 出错把堆栈写进 <out>/compile_error.txt, 无论成败都退出进程(不然界面会挂着)。
# PowerShell:
#   $env:QT_QPA_PLATFORM='offscreen'; $env:QT_QPA_FONTDIR='C:\Windows\Fonts'; $env:PLA_DRAW_SPEC=<spec.json>
#   & "<FreeCAD>\bin\freecad.exe" run_offscreen.py
import os
import traceback

HERE = os.path.dirname(os.path.abspath(__file__))
code = 0
try:
    # 方案里有 assembly → 装配图编译器, 否则零件图
    import json as _json

    _sp = os.environ.get("PLA_DRAW_SPEC", "")
    _is_asm = bool(_sp) and "assembly" in _json.load(open(_sp, encoding="utf-8-sig"))
    script = os.path.join(HERE, "compile_assembly.py" if _is_asm else "compile_freecad.py")
    src = open(script, encoding="utf-8").read()
    exec(compile(src, script, "exec"), {"__name__": "__compile__", "__file__": script})
except BaseException:
    code = 1
    try:
        import json

        spec = os.environ.get("PLA_DRAW_SPEC", "")
        sp = json.load(open(spec, encoding="utf-8-sig")) if spec else {}
        out = sp.get("out") or os.path.join(HERE, "out")
        base = sp.get("basename") or (sp.get("title") or {}).get("pn") or "drawing"
        os.makedirs(out, exist_ok=True)
        # 每张图一个错误文件(几张并行出图时不互相覆盖)
        open(os.path.join(out, base + ".compile_error.txt"), "w", encoding="utf-8").write(traceback.format_exc())
    except BaseException:
        pass
finally:
    # 先正常关文档(删掉它在缓存里的恢复目录), 再硬退出; 否则下次启动会弹"恢复文档"对话框, 离屏模式下永远等着
    try:
        import FreeCAD as App

        for name in list(App.listDocuments()):
            App.closeDocument(name)
    except BaseException:
        pass
    os._exit(code)
