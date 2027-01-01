pub const SYSCALL_SIZE: u64 = 4;

#[derive(Default)]
pub struct State {
	pub cpu: crate::aarch64::ThreadState,
	pub tid: u64,
	pub sigmask: u64,
	pub pending: u64,
	pub altstack: [u64; 3],
	pub dbt: *mut crate::dispatch::Dbt,
	pub next: u64,
	/// The blocks this thread may still run before another that waits.
	pub blocks_left: u64,
	pub trace: Vec<u64>,
}
impl State {
	pub fn sp(&self) -> u64 {
		self.cpu.guest.sp
	}
	pub fn set_sp(&mut self, sp: u64) {
		self.cpu.guest.sp = sp;
	}
	pub fn call(&self, _: &crate::mem::Mem) -> Option<Call> {
		let x = &self.cpu.guest.x;
		Some(Call {
			args: [x[0], x[1], x[2]],
			ret: x[30],
			sp: self.sp(),
		})
	}
	pub fn set_return(&mut self, value: u64) {
		self.cpu.guest.x[0] = value;
	}
	pub fn result(&self) -> u64 {
		self.cpu.guest.x[0]
	}
	pub fn syscall(&self) -> (u64, [u64; 6]) {
		let x = &self.cpu.guest.x;
		(x[8], x[..6].try_into().unwrap())
	}
	pub fn restart(&mut self, next: u64) -> u64 {
		next - SYSCALL_SIZE
	}
	pub fn set_result(&mut self, ret: i64, _: u64) {
		self.cpu.guest.x[0] = ret as u64;
	}
	pub fn client_result(&mut self, ret: u64) {
		self.cpu.guest.x[3] = ret;
	}
}
