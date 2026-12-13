fn main() {
    if let Err(error) = comet_serial::run() {
        eprintln!("串口进程退出: {error}");
        std::process::exit(1);
    }
}
