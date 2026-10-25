# SpringBun

Spring bun is a secure JavaScript executor that uses JavaScript core under the hood for running one off type script and JavaScript modules on both macOS and Linux. 

SpringBun is designed to facilitate running external code whether written by human users or AI agents in a fast and secure way, it can be used as is or in a micro VM like firecracker or G visor. 

Spring bond is designed to be a drop-in replacement for deno run. and is heavily inspired by bun and the now EOL Deno. it implements the same security guarantees that the Dino runtime provided, including restricted network access, restricted access to environment, variables limited to no file system, access and strict memory, and CPU and runtime limits.

On macOS all code is executed in JavaScript course and I’m Lennox. It’s executed using JavaScript cord GTK.

## SPringBun is not

unlike bun, SpringBun is not a full JavaScript typescript development environment. rather, it’s simply meant as a simple cross platform executor of single type script, JavaScript modules or one off commands. 

## Prerequisites 

on macOS, you can simply run the binary as directed in the getting started below

on Linux, install the JavaScript cord GTK development package using app or Yum or your Package manager of choice. 

# getting started

<Cursor Complete This Section>

Spring bun is designed to be a drop-in replacement for deno run. 

so they can simply execute a JavaScript  function. 

this code runs in a sandbox with no access to the Internet to file files or to any type of environment variable. 

it’s required that you proactively provided access to system resources

include an example of running a function, accessing an environment variable with the flags, then include a function accessing a file, then include a function getting data from an external domain make sure to document the allow and allow-env features


## using javascript/typescript modules 

before execution, SWC will be used to compile and bundle your script and any modules that it refers to setting up your project using any compliant ES module reference should work and all of your codes were one in a single bundled file within JavaScript core returning the output. 

Add some examples of this.

# JavaScript/Typescript Usage

all standard features of EcmaScript are available however this is not node.js. And only a small subset of functions like fetch are supplied. 

