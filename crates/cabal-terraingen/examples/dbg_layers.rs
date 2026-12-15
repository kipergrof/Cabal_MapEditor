use cabal_map::mcl::Mcl;
use cabal_map::terrain_mesh::extract_layers;
fn main() {
    let a: Vec<String> = std::env::args().collect();
    let m = Mcl::load(&a[1]).unwrap();
    let ex = extract_layers(&m);
    let (x0, z0): (usize, usize) = (a[2].parse().unwrap(), a[3].parse().unwrap());
    let ch = |t: u8| match t { 0 => '.', 37 => 'f', 18 => 's', 3 => 'C', 29 => 'p', _ => '?' };
    for z in z0..z0 + 50 {
        let mut l = String::new();
        for x in x0..x0 + 50 {
            let k = x * 256 + z;
            l.push(ch(ex.layers.tile2[k]));
            l.push(ch(ex.layers.tile1[k]));
            l.push(' ');
        }
        println!("{l}");
    }
}
