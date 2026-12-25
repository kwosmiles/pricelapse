//! 在 Windows 上把图标嵌进 exe。GPUI 会取编号为 1 的图标资源作为窗口和任务栏的图标。

fn main() {
    println!("cargo:rerun-if-changed=app.rc");
    println!("cargo:rerun-if-changed=../../assets/logo.ico");
    #[cfg(windows)]
    {
        // 找不到资源编译器时只是没有图标，不影响程序本身，所以失败不中断编译。
        let _ = embed_resource::compile("app.rc", embed_resource::NONE);
    }
}
