mod challenge;
mod ingress;
mod loopback;
use nova_frame::*;

const A: Mac = [2, 0, 0, 0, 0, 1];
const B: Mac = [2, 0, 0, 0, 0, 2];

fn demo() {
    let mut a = Port::new(A).unwrap();
    let mut b = Port::new(B).unwrap();
    a.authorize(B, 60).unwrap();
    a.sender().send(B, EXPERIMENT, b"demo").unwrap();
    b.inject(a.take_output().unwrap()).unwrap();
    let mut rx = b.receiver();
    let request = parse(rx.pop().unwrap()).unwrap();
    assert_eq!(&request.data[..4], b"demo");
    let claimed = request.src;
    assert_eq!(
        b.sender().send(claimed, EXPERIMENT, b"reply"),
        Err(TxError::NoPermit)
    );
    assert!(b.take_output().is_none());
    println!(
        "A -> B 收包成功。B 未获许可，实际发出 {} 字节。",
        b.stats().emitted_bytes
    );
    b.authorize(A, 60).unwrap();
    let mut tx = b.sender();
    assert_eq!(tx.send(A, EXPERIMENT, b"reply"), Ok(60));
    assert_eq!(tx.send(A, EXPERIMENT, b"reply"), Err(TxError::NoPermit));
    a.inject(b.take_output().unwrap()).unwrap();
    assert_eq!(&a.receiver().pop().unwrap()[14..19], b"reply");
    assert!(b.take_output().is_none());
    println!(
        "B -> A 授权一次，实际发出 {} 字节。重复使用已拒绝。",
        b.stats().emitted_bytes
    );
}

fn inspect(hex: &str) -> Result<(), &'static str> {
    if !hex.bytes().all(|b| b.is_ascii_hexdigit())
        || hex.len() > MAX * 2
        || !hex.len().is_multiple_of(2)
    {
        return Err("输入必须为连续十六进制字节，最多 1514 字节");
    }
    let mut buf = [0; MAX];
    for i in 0..hex.len() / 2 {
        buf[i] = u8::from_str_radix(&hex[2 * i..2 * i + 2], 16).map_err(|_| "十六进制输入无效")?;
    }
    match parse(&buf[..hex.len() / 2]) {
        Ok(f) => println!(
            "dst={:02x?} src={:02x?} type=0x{:04x} data_with_padding={}",
            f.dst,
            f.src,
            f.protocol,
            f.data.len()
        ),
        Err(e) => {
            eprintln!("reject={e:?}");
            return Err("帧格式错误");
        }
    }
    Ok(())
}

fn run() -> Result<(), &'static str> {
    let args: Vec<String> = std::env::args().skip(1).collect();
    match args.first().map(String::as_str) {
        None | Some("demo") if args.len() <= 1 => demo(),
        Some("inspect") if args.len() == 2 => inspect(&args[1])?,
        Some("loopback") if args.len() == 1 => {
            loopback::demo().map_err(|_| "loopback test failed")?;
        }
        Some("loop-rx") if args.len() == 3 => {
            let peer = args[1].parse::<u16>().map_err(|_| "invalid peer port")?;
            let count = args[2].parse::<usize>().map_err(|_| "invalid count")?;
            loopback::receive(peer, count, std::io::stdout().lock())
                .map_err(|_| "loopback receive failed")?;
        }
        Some("ingress") if args.len() == 1 => {
            ingress::serve(std::io::stdin().lock(), std::io::stdout().lock())
                .map_err(|_| "invalid or incomplete input, or pipe I/O failure")?;
        }
        Some("trace") if args.len() == 2 => {
            let seed = args[1].parse::<u64>().map_err(|_| "种子须为无符号整数")?;
            challenge::run_trace(seed, 4096, |rx, depth, wire| {
                println!("{rx} {depth} {wire}");
            });
        }
        Some("challenge") if args.len() <= 3 => {
            let seed = args
                .get(1)
                .map_or(Ok(20261227), |s| s.parse::<u64>())
                .map_err(|_| "种子须为无符号整数")?;
            let rounds = args
                .get(2)
                .map_or(Ok(1_000_000), |s| s.parse::<u32>())
                .map_err(|_| "轮数须为正整数")?;
            if !(1..=10_000_000).contains(&rounds) {
                return Err("轮数范围 1..10000000");
            }
            println!("seed={seed} rounds={rounds}");
            let first = challenge::replay(seed, rounds);
            let second = challenge::replay(seed, rounds);
            assert_eq!(first, second);
            println!("两次回放均与参考模型一致。单次结果 {first:?}");
        }
        _ => {
            return Err(
                "用法 nova-frame demo | inspect HEX | challenge [seed] [rounds] | trace seed | ingress | loopback | loop-rx port count",
            );
        }
    }
    Ok(())
}

fn main() -> std::process::ExitCode {
    match run() {
        Ok(()) => std::process::ExitCode::SUCCESS,
        Err(msg) => {
            eprintln!("{msg}");
            std::process::ExitCode::FAILURE
        }
    }
}
